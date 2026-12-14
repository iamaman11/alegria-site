//! Compile a bounded native user recipe into the existing generic Temporal V2 DAG.
//!
//! The recipe contains only installed operation references, literal JSON DTOs
//! and typed producer links. It cannot supply a tenant, effect, route, task
//! queue, owner command or authorization policy. Concrete DTO validation is
//! still performed by each owner's ValidateOnly child before execution.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    owner_content_hash, preflight_unadmitted_site_architect_v2_start, AdmittedArtifactV1,
    ArtifactBinding, ArtifactId, EffectId, ExecutionPlan, ExternalArtifact, IdempotencyPolicy,
    OperationContract, OperationDagRunV6, OperationInstanceId, OperationNode, OperationRef,
    OwnerCommandWireV1, PlanHash, PortId, RunScope, SiteArchitectExpectedStartV1,
    TrustedRouteCatalog, DAG_MAX_NODES, OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
};

/// A single literal may use the whole existing command payload budget.
/// The aggregate literal budget and the actual serialized DAG budget still
/// apply. The authenticated command envelope consumes part of this budget.
pub const INLINE_RECIPE_MAX_LITERAL_BYTES: usize =
    crate::signed_native_mcp_v1::NATIVE_MCP_MAX_PAYLOAD_BYTES;
pub(crate) const MAX_TOTAL_LITERAL_BYTES: usize = INLINE_RECIPE_MAX_LITERAL_BYTES;
const MAX_STEP_ID_BYTES: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InlinePureRecipe {
    pub steps: Vec<InlinePureRecipeStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InlinePureRecipeStep {
    pub id: OperationInstanceId,
    pub operation: OperationRef,
    pub inputs: BTreeMap<PortId, InlinePureSource>,
    #[serde(default)]
    pub after: BTreeSet<OperationInstanceId>,
}

/// Each concrete input port gets either an inline user DTO or one exact
/// installed producer port. Output names are always inferred from the owner.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InlinePureSource {
    Literal {
        /// Canonical bounded JSON-object bytes are prepared only by the
        /// CLI transport adapter. This generic plan compiler cannot inspect
        /// untyped input keys or interpret an owner's concrete DTO.
        payload: Vec<u8>,
    },
    Produced {
        step: OperationInstanceId,
        port: PortId,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InlinePureRecipeError {
    #[error("pure recipe must contain a bounded nonempty set of steps")]
    InvalidStepCount,
    #[error("recipe step identifier is invalid or duplicated")]
    InvalidStepIdentity,
    #[error("recipe tenant or correlation identifier is invalid")]
    InvalidScope,
    #[error("recipe operation is not an installed zero-effect pure owner")]
    OperationNotEligible,
    #[error("recipe input ports or producer references do not match installed contracts")]
    InvalidBinding,
    #[error("recipe inline DTO exceeds the bounded JSON input budget")]
    InvalidLiteral,
    #[error("recipe cannot compile to a checked native Temporal V2 plan")]
    ContractMismatch,
}

impl InlinePureRecipe {
    /// Compile-time transport rebinding for an independently attested
    /// schedule occurrence. Preserve all business input fields and the
    /// tenant. Never accept a caller-selected scope path or foreign scope.
    pub fn bind_scheduled_scope(
        &self,
        installed: &TrustedRouteCatalog,
        tenant_id: &str,
        schedule_id: &str,
        occurrence_id: &str,
    ) -> Result<Self, InlinePureRecipeError> {
        if !valid_scope(tenant_id, schedule_id) || !valid_scope(tenant_id, occurrence_id) {
            return Err(InlinePureRecipeError::InvalidScope);
        }
        let mut recipe = self.clone();
        for step in &mut recipe.steps {
            let Some(path) = installed.native_command_scope_path(&step.operation) else {
                continue;
            };
            let port = installed
                .native_command_input(&step.operation)
                .ok_or(InlinePureRecipeError::InvalidBinding)?;
            let Some(InlinePureSource::Literal { payload }) = step.inputs.get_mut(port) else {
                return Err(InlinePureRecipeError::InvalidBinding);
            };
            if payload.len() > INLINE_RECIPE_MAX_LITERAL_BYTES {
                return Err(InlinePureRecipeError::InvalidLiteral);
            }
            let mut value = crate::decode_unique_schema_json(payload)
                .map_err(|_| InlinePureRecipeError::InvalidLiteral)?;
            let mut slot = &mut value;
            for key in path {
                slot = slot
                    .as_object_mut()
                    .and_then(|object| object.get_mut(key))
                    .ok_or(InlinePureRecipeError::InvalidScope)?;
            }
            let mut scope: RunScope = serde_json::from_value(slot.clone())
                .map_err(|_| InlinePureRecipeError::InvalidScope)?;
            if scope.tenant_id != tenant_id || scope.run_id != schedule_id {
                return Err(InlinePureRecipeError::InvalidScope);
            }
            if schedule_id != occurrence_id {
                scope.run_id = occurrence_id.to_owned();
                *slot =
                    serde_json::to_value(scope).map_err(|_| InlinePureRecipeError::InvalidScope)?;
                *payload = serde_json::to_vec(&value)
                    .map_err(|_| InlinePureRecipeError::InvalidLiteral)?;
            }
        }
        Ok(recipe)
    }
}

fn valid_step_id(id: &OperationInstanceId) -> bool {
    !id.as_str().is_empty()
        && id.as_str().len() <= MAX_STEP_ID_BYTES
        && id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

pub(crate) fn valid_scope(tenant_id: &str, run_id: &str) -> bool {
    !tenant_id.is_empty()
        && tenant_id.len() <= 128
        && tenant_id.trim() == tenant_id
        && tenant_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        && uuid::Uuid::parse_str(run_id)
            .ok()
            .is_some_and(|id| !id.is_nil() && id.to_string() == run_id)
}

/// Frozen single-step artifact names and byte budget are compatibility
/// details of the old authoring API, not a second plan compiler.
#[derive(Clone, Copy)]
pub(crate) enum InlinePureLayout {
    Recipe,
    SingleV1,
}

impl InlinePureLayout {
    fn literal_limit(self) -> usize {
        match self {
            Self::Recipe => INLINE_RECIPE_MAX_LITERAL_BYTES,
            Self::SingleV1 => MAX_TOTAL_LITERAL_BYTES,
        }
    }

    fn result_artifact(self, step: &OperationInstanceId, port: &PortId) -> ArtifactId {
        match self {
            Self::Recipe => ArtifactId(format!("produced:{}:{}", step.as_str(), port.as_str())),
            Self::SingleV1 => "result".into(),
        }
    }

    fn source_artifact(self, step: &OperationInstanceId, port: &PortId) -> ArtifactId {
        match self {
            Self::Recipe => ArtifactId(format!("source:{}:{}", step.as_str(), port.as_str())),
            Self::SingleV1 => "source".into(),
        }
    }
}

/// One reusable compiler for arbitrary *installed* pure owner graphs.
/// It performs no provider I/O or Temporal Start and issues no admission.
pub fn compile_inline_pure_recipe(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    recipe: &InlinePureRecipe,
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureRecipeError> {
    compile_inline_pure_recipe_inner(
        installed,
        tenant_id,
        run_id,
        recipe,
        InlinePureLayout::Recipe,
        AuthoringMode::PureOnly,
    )
}

/// Structural authoring of any installed contract, including effects.
/// Its output is NOT permission to start execution. The caller cannot
/// specify effects: the exact installed contract is the only source.
pub fn compile_unadmitted_inline_recipe(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    recipe: &InlinePureRecipe,
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureRecipeError> {
    compile_inline_pure_recipe_inner(
        installed,
        tenant_id,
        run_id,
        recipe,
        InlinePureLayout::Recipe,
        AuthoringMode::StructuralOnly,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthoringMode {
    PureOnly,
    StructuralOnly,
}

pub(crate) fn compile_inline_pure_recipe_inner(
    installed: &TrustedRouteCatalog,
    tenant_id: &str,
    run_id: &str,
    recipe: &InlinePureRecipe,
    layout: InlinePureLayout,
    mode: AuthoringMode,
) -> Result<(OperationDagRunV6, SiteArchitectExpectedStartV1), InlinePureRecipeError> {
    if !valid_scope(tenant_id, run_id) {
        return Err(InlinePureRecipeError::InvalidScope);
    }
    if recipe.steps.is_empty() || recipe.steps.len() > DAG_MAX_NODES {
        return Err(InlinePureRecipeError::InvalidStepCount);
    }

    if matches!(layout, InlinePureLayout::SingleV1)
        && (recipe.steps.len() != 1
            || recipe.steps[0].id.as_str() != "one_step"
            || recipe.steps[0].inputs.len() != 1
            || !recipe.steps[0].after.is_empty()
            || !matches!(
                recipe.steps[0].inputs.values().next(),
                Some(InlinePureSource::Literal { .. })
            ))
    {
        return Err(InlinePureRecipeError::InvalidBinding);
    }

    // Collect only independently installed owner contracts first. Produced
    // links can reference a later node, while cycles are rejected by seal.
    let mut contracts = BTreeMap::<OperationInstanceId, OperationContract>::new();
    let mut operations = BTreeSet::<OperationRef>::new();
    for step in &recipe.steps {
        if !valid_step_id(&step.id) || contracts.contains_key(&step.id) {
            return Err(InlinePureRecipeError::InvalidStepIdentity);
        }
        let contract = installed
            .catalog()
            .contract(&step.operation)
            .ok_or(InlinePureRecipeError::OperationNotEligible)?;
        if mode == AuthoringMode::PureOnly
            && (contract.idempotency != IdempotencyPolicy::Pure || !contract.effects.is_empty())
        {
            return Err(InlinePureRecipeError::OperationNotEligible);
        }
        if matches!(layout, InlinePureLayout::SingleV1) && contract.outputs.len() != 1 {
            return Err(InlinePureRecipeError::OperationNotEligible);
        }
        if step.inputs.keys().collect::<BTreeSet<_>>()
            != contract.inputs.keys().collect::<BTreeSet<_>>()
        {
            return Err(InlinePureRecipeError::InvalidBinding);
        }
        contracts.insert(step.id.clone(), contract.clone());
        operations.insert(step.operation.clone());
    }

    let scope = RunScope {
        tenant_id: tenant_id.into(),
        run_id: run_id.into(),
    };
    let provenance = "inline-user-input-unverified".to_owned();
    let mut external_artifacts = BTreeMap::new();
    let mut admitted = BTreeMap::new();
    let mut owner_commands = BTreeMap::new();
    let mut nodes = Vec::with_capacity(recipe.steps.len());
    let mut total_bytes = 0_usize;
    let mut allowed_effects = BTreeSet::<EffectId>::new();

    for step in &recipe.steps {
        let contract = &contracts[&step.id];
        let mut inputs = BTreeMap::new();
        for (port, source) in &step.inputs {
            let binding = match source {
                InlinePureSource::Literal { payload } => {
                    total_bytes = total_bytes.saturating_add(payload.len());
                    if payload.is_empty()
                        || payload.first() != Some(&b'{')
                        || payload.last() != Some(&b'}')
                        || payload.len() > layout.literal_limit()
                        || total_bytes > MAX_TOTAL_LITERAL_BYTES
                    {
                        return Err(InlinePureRecipeError::InvalidLiteral);
                    }
                    let id = layout.source_artifact(&step.id, port);
                    let schema = contract.inputs[port].clone();
                    external_artifacts.insert(
                        id.clone(),
                        ExternalArtifact {
                            schema: schema.clone(),
                            scope: scope.clone(),
                            provenance: provenance.clone(),
                        },
                    );
                    admitted.insert(
                        id.clone(),
                        AdmittedArtifactV1 {
                            schema,
                            scope: scope.clone(),
                            provenance: provenance.clone(),
                            payload: payload.clone(),
                        },
                    );
                    ArtifactBinding::External { artifact: id }
                }
                InlinePureSource::Produced {
                    step: producer,
                    port: producer_port,
                } => {
                    let producer_contract = contracts
                        .get(producer)
                        .ok_or(InlinePureRecipeError::InvalidBinding)?;
                    if producer == &step.id
                        || producer_contract.outputs.get(producer_port) != contract.inputs.get(port)
                    {
                        return Err(InlinePureRecipeError::InvalidBinding);
                    }
                    ArtifactBinding::Produced {
                        producer: producer.clone(),
                        port: producer_port.clone(),
                        artifact: layout.result_artifact(producer, producer_port),
                    }
                }
            };
            inputs.insert(port.clone(), binding);
        }
        let outputs = contract
            .outputs
            .keys()
            .map(|port| (port.clone(), layout.result_artifact(&step.id, port)))
            .collect();
        allowed_effects.extend(contract.effects.iter().cloned());
        nodes.push(OperationNode {
            instance: step.id.clone(),
            operation: step.operation.clone(),
            inputs,
            outputs,
            after: step.after.clone(),
            permitted_effects: contract.effects.clone(),
        });
        // A command-input binding belongs to the installed owner, not to
        // the recipe author. Preserve the exact admitted bytes; a Produced
        // value cannot be known or sealed at Start and must be rejected.
        let command_bytes = match installed.native_command_input(&step.operation) {
            Some(port) => match step.inputs.get(port) {
                Some(InlinePureSource::Literal { payload }) => payload.clone(),
                _ => return Err(InlinePureRecipeError::InvalidBinding),
            },
            None => b"{}".to_vec(),
        };
        owner_commands.insert(
            step.id.clone(),
            OwnerCommandWireV1 {
                operation: step.operation.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract
                    .fingerprint()
                    .map_err(|_| InlinePureRecipeError::ContractMismatch)?,
                command_bytes,
            },
        );
    }

    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope,
        allowed_effects,
        external_artifacts,
        pinned_contracts: Vec::new(),
        nodes,
        hash: PlanHash(String::new()),
    }
    .seal(installed.catalog())
    .map_err(|_| InlinePureRecipeError::ContractMismatch)?;
    let pinned_routes = installed
        .trusted_snapshot_for(operations.iter())
        .map_err(|_| InlinePureRecipeError::ContractMismatch)?;
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        plan,
        admitted,
        owner_commands,
        pinned_routes,
    };
    let expected = SiteArchitectExpectedStartV1 {
        schema_revision: SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
        plan_hash: run.plan.hash.clone(),
        command_hashes: run
            .owner_commands
            .iter()
            .map(|(id, cmd)| (id.clone(), owner_content_hash(&cmd.command_bytes)))
            .collect(),
        source_payload_hashes: run
            .admitted
            .iter()
            .map(|(id, artifact)| (id.clone(), owner_content_hash(&artifact.payload)))
            .collect(),
    };
    // SingleV1 has already checked its one-node shape above; all layouts
    // use exactly the same native plan/route/payload preflight.
    preflight_unadmitted_site_architect_v2_start(&run, installed, &expected).map_err(|error| {
        match error {
            crate::SiteArchitectStartPreflightError::InvalidRun(crate::GenericDagError::Run(
                crate::JsonBudgetError::ResourceBudgetExceeded { .. },
            )) => InlinePureRecipeError::InvalidLiteral,
            _ => InlinePureRecipeError::ContractMismatch,
        }
    })?;
    Ok((run, expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ArtifactSchema, OperationId, OperationOwnerId, PinnedOwnerRouteV1,
        OWNER_OPERATION_CHILD_TYPE_V1,
    };

    fn installed() -> TrustedRouteCatalog {
        let mut routes = TrustedRouteCatalog::default();
        for (index, (id, input, output)) in [
            (
                "semantic.entity_spans",
                "semantic.text",
                "semantic.mentions",
            ),
            (
                "semantic.canonicalize_mentions",
                "semantic.mentions",
                "semantic.canonical",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let reference = OperationRef {
                id: OperationId(id.into()),
                revision: 1,
            };
            let contract = OperationContract {
                reference: reference.clone(),
                owner: OperationOwnerId(format!("pure_owner_{index}")),
                inputs: BTreeMap::from([(
                    PortId("input".into()),
                    ArtifactSchema {
                        id: input.into(),
                        revision: 1,
                    },
                )]),
                outputs: BTreeMap::from([(
                    PortId("output".into()),
                    ArtifactSchema {
                        id: output.into(),
                        revision: 1,
                    },
                )]),
                invalidates: BTreeSet::new(),
                effects: BTreeSet::new(),
                idempotency: IdempotencyPolicy::Pure,
            };
            routes
                .register(
                    contract.clone(),
                    PinnedOwnerRouteV1 {
                        operation: reference,
                        owner: contract.owner.clone(),
                        contract_hash: contract.fingerprint().unwrap(),
                        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
                        task_queue: format!("alegria-pure-owner-{index}-v1"),
                        build_id: "a".repeat(40),
                    },
                )
                .unwrap();
        }
        routes
    }

    fn example_recipe() -> InlinePureRecipe {
        InlinePureRecipe {
            steps: vec![
                InlinePureRecipeStep {
                    id: "extract".into(),
                    operation: OperationRef {
                        id: OperationId("semantic.entity_spans".into()),
                        revision: 1,
                    },
                    inputs: BTreeMap::from([(
                        PortId("input".into()),
                        InlinePureSource::Literal {
                            payload: br#"{"raw_text":"one EUR"}"#.to_vec(),
                        },
                    )]),
                    after: BTreeSet::new(),
                },
                InlinePureRecipeStep {
                    id: "normalize".into(),
                    operation: OperationRef {
                        id: OperationId("semantic.canonicalize_mentions".into()),
                        revision: 1,
                    },
                    inputs: BTreeMap::from([(
                        PortId("input".into()),
                        InlinePureSource::Produced {
                            step: "extract".into(),
                            port: "output".into(),
                        },
                    )]),
                    after: BTreeSet::new(),
                },
            ],
        }
    }

    #[test]
    fn schedule_firings_compile_distinct_runs_without_granting_execution() {
        use crate::scheduled_recipe::{ScheduleTimingV1, ScheduledRecipeV1};

        let installed = installed();
        let definition = ScheduledRecipeV1 {
            timing: ScheduleTimingV1::Interval {
                first_at_utc_seconds: 1_800_000_000,
                every_seconds: 37,
                last_at_utc_seconds: Some(1_800_000_074),
            },
            recipe: example_recipe(),
        };
        let (first, expected) = definition
            .compile_occurrence(
                &installed,
                "tenant",
                "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a",
                1_800_000_000,
            )
            .unwrap();
        let (next, _) = definition
            .compile_occurrence(
                &installed,
                "tenant",
                "a8f2703e-454d-4c12-8f36-fef1834559d1",
                1_800_000_037,
            )
            .unwrap();
        assert_ne!(first.plan.scope.run_id, next.plan.scope.run_id);
        assert_ne!(first.plan.hash, next.plan.hash);
        assert_eq!(first.plan.nodes, next.plan.nodes);
        let report =
            preflight_unadmitted_site_architect_v2_start(&first, &installed, &expected).unwrap();
        assert_eq!(report.owner_admission, "not_issued");
        assert_eq!(report.execution, "not_started");
        assert!(definition
            .compile_occurrence(
                &installed,
                "tenant",
                "a8f2703e-454d-4c12-8f36-fef1834559d1",
                1_800_000_038,
            )
            .is_err());
    }

    #[test]
    fn composes_two_installed_pure_owners_with_a_real_typed_produced_edge() {
        let installed = installed();
        let recipe = example_recipe();
        let (run, expected) = compile_inline_pure_recipe(
            &installed,
            "tenant",
            "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a",
            &recipe,
        )
        .unwrap();
        assert_eq!(run.plan.nodes.len(), 2);
        assert_eq!(run.admitted.len(), 1);
        assert_eq!(run.pinned_routes.len(), 2);
        assert_ne!(run.pinned_routes[0].owner, run.pinned_routes[1].owner);
        assert!(run.plan.allowed_effects.is_empty());
        assert_eq!(expected.plan_hash, run.plan.hash);
        assert!(matches!(
            &run.plan.nodes[1].inputs[&PortId("input".into())],
            ArtifactBinding::Produced { producer, port, .. }
                if producer.as_str() == "extract" && port.as_str() == "output"
        ));
    }

    #[test]
    fn catalog_discovers_exact_versioned_ports_and_compiler_rejects_mismatch() {
        let baseline = installed();
        let recipe = example_recipe();
        let producer = &recipe.steps[0].operation;
        let consumer = &recipe.steps[1].operation;
        let ports = baseline.catalog().port_compatibility(consumer).unwrap();
        assert_eq!(
            ports.producers_by_input[&PortId::from("input")],
            vec![crate::CompatibleOperationPortV1 {
                operation: producer.clone(),
                port: "output".into(),
            }]
        );
        assert!(ports.consumers_by_output[&PortId::from("output")].is_empty());
        let ports = baseline.catalog().port_compatibility(producer).unwrap();
        assert_eq!(
            ports.consumers_by_output[&PortId::from("output")],
            vec![crate::CompatibleOperationPortV1 {
                operation: consumer.clone(),
                port: "input".into(),
            }]
        );
        assert!(ports.producers_by_input[&PortId::from("input")].is_empty());

        let mut routes = TrustedRouteCatalog::default();
        for step in &recipe.steps {
            let mut contract = baseline
                .catalog()
                .contract(&step.operation)
                .unwrap()
                .clone();
            let mut route = baseline
                .trusted_snapshot_for([&step.operation])
                .unwrap()
                .remove(0);
            if &step.operation == consumer {
                contract
                    .inputs
                    .get_mut(&PortId::from("input"))
                    .unwrap()
                    .revision = 2;
                route.contract_hash = contract.fingerprint().unwrap();
            }
            routes.register(contract, route).unwrap();
        }
        let ports = routes.catalog().port_compatibility(consumer).unwrap();
        assert!(ports.producers_by_input[&PortId::from("input")].is_empty());
        assert_eq!(
            compile_unadmitted_inline_recipe(
                &routes,
                "tenant",
                "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a",
                &recipe,
            )
            .unwrap_err(),
            InlinePureRecipeError::InvalidBinding
        );
    }

    #[test]
    fn structural_authoring_derives_effects_but_pure_execution_compiler_refuses_them() {
        let baseline = installed();
        let recipe = example_recipe();
        let mut routes = TrustedRouteCatalog::default();
        for step in &recipe.steps {
            let mut contract = baseline
                .catalog()
                .contract(&step.operation)
                .unwrap()
                .clone();
            let mut route = baseline
                .trusted_snapshot_for([&step.operation])
                .unwrap()
                .remove(0);
            if step.id.as_str() == "normalize" {
                contract.effects.insert("example.write".into());
                contract.idempotency = IdempotencyPolicy::AtMostOnce;
                route.contract_hash = contract.fingerprint().unwrap();
            }
            routes.register(contract, route).unwrap();
        }
        let id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let (run, expected) =
            compile_unadmitted_inline_recipe(&routes, "tenant", id, &recipe).unwrap();
        assert_eq!(
            run.plan.allowed_effects,
            BTreeSet::from(["example.write".into()])
        );
        assert!(run.plan.nodes[0].permitted_effects.is_empty());
        assert_eq!(
            run.plan.nodes[1].permitted_effects,
            run.plan.allowed_effects
        );
        let report =
            preflight_unadmitted_site_architect_v2_start(&run, &routes, &expected).unwrap();
        assert_eq!(report.owner_admission, "not_issued");
        assert_eq!(report.execution, "not_started");
        assert_eq!(
            compile_inline_pure_recipe(&routes, "tenant", id, &recipe).unwrap_err(),
            InlinePureRecipeError::OperationNotEligible
        );
    }

    #[test]
    fn installed_command_port_binds_exact_literal_and_rejects_produced_command() {
        let baseline = installed();
        let mut recipe = example_recipe();
        let mut routes = TrustedRouteCatalog::default();
        for step in &recipe.steps {
            let mut contract = baseline
                .catalog()
                .contract(&step.operation)
                .unwrap()
                .clone();
            let mut route = baseline
                .trusted_snapshot_for([&step.operation])
                .unwrap()
                .remove(0);
            if step.id.as_str() == "normalize" {
                contract.effects.insert("example.write".into());
                contract.idempotency = IdempotencyPolicy::AtMostOnce;
                route.contract_hash = contract.fingerprint().unwrap();
            }
            routes.register(contract, route).unwrap();
        }
        let operation = recipe.steps[1].operation.clone();
        assert!(routes
            .register_native_command_input(&operation, "unknown".into())
            .is_err());
        assert!(routes
            .register_native_command_input(&recipe.steps[0].operation, "input".into())
            .is_err());
        routes
            .register_native_command_input(&operation, "input".into())
            .unwrap();
        assert!(routes
            .register_native_command_input(&operation, "input".into())
            .is_err());
        let id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        assert_eq!(
            compile_unadmitted_inline_recipe(&routes, "tenant", id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidBinding
        );
        let payload = br#"{"value":"exact command","limit":10}"#.to_vec();
        recipe.steps[1].inputs.insert(
            "input".into(),
            InlinePureSource::Literal {
                payload: payload.clone(),
            },
        );
        let (run, expected) =
            compile_unadmitted_inline_recipe(&routes, "tenant", id, &recipe).unwrap();
        assert_eq!(run.owner_commands[&"extract".into()].command_bytes, b"{}");
        let node = &run.plan.nodes[1];
        let ArtifactBinding::External { artifact } = &node.inputs[&"input".into()] else {
            panic!("expected literal command artifact");
        };
        assert_eq!(run.admitted[artifact].payload, payload);
        assert_eq!(run.owner_commands[&node.instance].command_bytes, payload);
        assert_eq!(
            expected.command_hashes[&node.instance],
            owner_content_hash(&payload)
        );
        let report =
            preflight_unadmitted_site_architect_v2_start(&run, &routes, &expected).unwrap();
        assert_eq!(report.execution, "not_started");
        assert_eq!(report.owner_admission, "not_issued");

        let mut forged = run.clone();
        forged
            .owner_commands
            .get_mut(&node.instance)
            .unwrap()
            .command_bytes = b"{}".to_vec();
        assert!(routes.validate_run_routes(&forged).is_err());
        let mut forged = run.clone();
        forged.admitted.get_mut(artifact).unwrap().payload = b"{}".to_vec();
        assert!(routes.validate_run_routes(&forged).is_err());
        let (single, _) =
            crate::compile_unadmitted_inline_step_v1(&routes, "tenant", id, &operation, &payload)
                .unwrap();
        assert_eq!(
            single.owner_commands[&"one_step".into()].command_bytes,
            payload
        );

        routes
            .register_native_command_scope_path(&operation, vec!["target".into(), "scope".into()])
            .unwrap();
        let scoped = serde_json::json!({
            "target": {
                "scope": {"tenant_id": "tenant", "run_id": id},
                "limit": 10
            }
        });
        recipe.steps[1].inputs.insert(
            "input".into(),
            InlinePureSource::Literal {
                payload: serde_json::to_vec(&scoped).unwrap(),
            },
        );
        let next_id = "a8f2703e-454d-4c12-8f36-fef1834559d1";
        let bound = recipe
            .bind_scheduled_scope(&routes, "tenant", id, next_id)
            .unwrap();
        let (next, _) =
            compile_unadmitted_inline_recipe(&routes, "tenant", next_id, &bound).unwrap();
        let mut expected = scoped.clone();
        expected["target"]["scope"]["run_id"] = serde_json::json!(next_id);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(
                &next.owner_commands[&"normalize".into()].command_bytes
            )
            .unwrap(),
            expected
        );
        assert_eq!(next.plan.scope.run_id, next_id);
        assert_eq!(
            recipe
                .bind_scheduled_scope(&routes, "foreign", id, next_id)
                .unwrap_err(),
            InlinePureRecipeError::InvalidScope
        );
        assert_eq!(
            recipe
                .bind_scheduled_scope(&routes, "tenant", next_id, id)
                .unwrap_err(),
            InlinePureRecipeError::InvalidScope
        );
    }

    #[test]
    fn large_literal_uses_shared_budget_and_preserves_exact_bytes() {
        let installed = installed();
        let run_id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let mut recipe = example_recipe();
        let payload = format!("{{\"raw_text\":\"{}\"}}", "Ж".repeat(128 * 1024)).into_bytes();
        assert!(payload.len() > 8 * 1024);
        recipe.steps[0].inputs.insert(
            "input".into(),
            InlinePureSource::Literal {
                payload: payload.clone(),
            },
        );
        let (run, _) = compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap();
        assert_eq!(run.admitted.values().next().unwrap().payload, payload);
        assert!(serde_json::to_vec(&run).unwrap().len() <= crate::DAG_MAX_INPUT_BYTES);

        let oversized = format!(
            "{{\"raw_text\":\"{}\"}}",
            "x".repeat(INLINE_RECIPE_MAX_LITERAL_BYTES)
        )
        .into_bytes();
        recipe.steps[0].inputs.insert(
            "input".into(),
            InlinePureSource::Literal { payload: oversized },
        );
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidLiteral
        );

        // A valid literal below the command budget can still exceed the
        // actual serialized Start envelope because of JSON byte arrays.
        let mut recipe = example_recipe();
        let payload = format!(
            "{{\"raw_text\":\"{}\"}}",
            "Ж".repeat((INLINE_RECIPE_MAX_LITERAL_BYTES - 32) / 2)
        )
        .into_bytes();
        assert!(payload.len() < INLINE_RECIPE_MAX_LITERAL_BYTES);
        recipe.steps[0]
            .inputs
            .insert("input".into(), InlinePureSource::Literal { payload });
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidLiteral
        );

        // Individually valid literals must not bypass the aggregate budget.
        let mut recipe = example_recipe();
        let payload = format!(
            "{{\"raw_text\":\"{}\"}}",
            "x".repeat(INLINE_RECIPE_MAX_LITERAL_BYTES / 2)
        )
        .into_bytes();
        for step in &mut recipe.steps {
            step.inputs.insert(
                "input".into(),
                InlinePureSource::Literal {
                    payload: payload.clone(),
                },
            );
        }
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidLiteral
        );
    }

    #[test]
    fn uninstalled_invalid_ports_or_cycle_never_compile() {
        let installed = installed();
        let run_id = "8bccca4f-a6e5-46f4-bcc1-3d5983d8d10a";
        let mut recipe = example_recipe();
        recipe.steps[1].inputs.clear();
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidBinding
        );
        let mut recipe = example_recipe();
        recipe.steps[1].operation.id = "provider.unknown".into();
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::OperationNotEligible
        );
        let mut recipe = example_recipe();
        recipe.steps[0].after.insert("normalize".into());
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::ContractMismatch
        );
        let mut recipe = example_recipe();
        recipe.steps[0].inputs.insert(
            "input".into(),
            InlinePureSource::Literal {
                payload: b"[]".to_vec(),
            },
        );
        assert_eq!(
            compile_inline_pure_recipe(&installed, "tenant", run_id, &recipe).unwrap_err(),
            InlinePureRecipeError::InvalidLiteral
        );
    }
}
