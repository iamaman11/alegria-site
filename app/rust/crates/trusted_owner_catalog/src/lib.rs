//! Shared, deployment-owned catalog for native, statically typed owner child routes.
//!
//! This JSON file is a process configuration trust root, NOT a DAG-manifest
//! field. The worker reads it once; every Workflow Start History pins the
//! exact subset of registered routes, checked again on every replay. A changed
//! catalog must not silently reinterpret an already started Workflow.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use operation_protocol::{
    decode_unique_schema_json, ArtifactTypeId, ContractCatalog, ContractHash, IdempotencyPolicy,
    OperationContract, OperationOwnerId, OperationRef, OwnerDtoDescriptorFormatV3,
    OwnerDtoDescriptorV3, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId,
    TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE, OPERATION_DAG_PARENT_QUEUE_V2,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use prost::Message;
use prost_types::FileDescriptorSet;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const TRUSTED_CATALOG_ROOT: &str = "/etc/alegria";
// Aggregate deployment-file resource budget, not an operation count or a wire limit.
// Full native export at a6f120a measured 4,204,331 input bytes across 26
// exporters; the previous 4 MiB aggregate budget refused the assembled file.
// Keep bounded decoding with headroom and measure every complete PR catalog.
// Individual V3 descriptor limits and all trust checks remain unchanged.
pub const MAX_CATALOG_BYTES: u64 = 8 * 1024 * 1024;
pub const TRUSTED_DECLARATION_SCHEMA_REVISION_V1: u16 = 1;

#[cfg(unix)]
fn verify_immutable_directory(path: &Path, trusted_uid: u32) -> Result<()> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("inspect trusted catalog directory {}", path.display()))?;
    anyhow::ensure!(
        meta.is_dir()
            && !meta.file_type().is_symlink()
            && meta.uid() == trusted_uid
            && meta.mode() & 0o022 == 0,
        "catalog directory must be trusted-owned, nonsymlink, non-group/world writable"
    );
    Ok(())
}

#[cfg(unix)]
fn verify_immutable_file(path: &Path, trusted_uid: u32) -> Result<()> {
    use std::os::unix::fs::MetadataExt;

    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("inspect trusted catalog file {}", path.display()))?;
    anyhow::ensure!(
        meta.is_file()
            && !meta.file_type().is_symlink()
            && meta.uid() == trusted_uid
            && meta.mode() & 0o022 == 0,
        "catalog file must be regular, trusted-owned, nonsymlink and non-group/world writable"
    );
    anyhow::ensure!(
        meta.len() <= MAX_CATALOG_BYTES,
        "trusted owner route catalog exceeds the maximum size: {} bytes (limit {})",
        meta.len(),
        MAX_CATALOG_BYTES
    );
    Ok(())
}

/// The routing registry is executable authority. Never load an arbitrary
/// user-writable absolute JSON path, even if the manifest pins its bytes.
#[cfg(unix)]
fn validate_config_file_trust(path: &Path) -> Result<()> {
    use std::path::Component;

    let trusted_root = Path::new(TRUSTED_CATALOG_ROOT);
    anyhow::ensure!(
        path.starts_with(trusted_root) && path != trusted_root,
        "trusted owner catalog must reside under {TRUSTED_CATALOG_ROOT}"
    );
    anyhow::ensure!(
        path.components()
            .all(|component| !matches!(component, Component::ParentDir | Component::CurDir)),
        "trusted catalog path must not contain dot or parent traversal"
    );
    // Check EVERY parent, not just the JSON file. Symlinks or any writable
    // directory in the chain could replace a previously trusted catalog.
    let mut current = path.parent();
    while let Some(dir) = current {
        verify_immutable_directory(dir, 0)?;
        current = dir.parent();
    }
    verify_immutable_file(path, 0)
}

#[cfg(not(unix))]
fn validate_config_file_trust(_path: &Path) -> Result<()> {
    anyhow::bail!("generic DAG trusted owner catalog requires Unix file ownership checks")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustedCatalogFileV1 {
    schema_revision: u16,
    entries: Vec<TrustedRegistrationV1>,
    /// V3 also accepts pure owner schemas; pure operations do not have an
    /// effectful child route and must never receive a fabricated one.
    #[serde(default)]
    schema_entries: Vec<TrustedSchemaRegistrationV3>,
}

/// Execution capability declared by a compiled owner in its existing V3
/// export. This is not an entitlement, a new operation or a live-readiness
/// proof. LocalPolicyV1 requires an independently enforced, bounded local
/// effect. Retry semantics are independent: AtMostOnce forbids ambiguous
/// retries, not the initial Start. Paid effects need their own metering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeEffectAdmissionV1 {
    LocalPolicyV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeStartModeV1 {
    Pure,
    InstalledPolicy,
    Unavailable,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrustedRegistrationV1 {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    /// Optional in historical v1; mandatory in v2 for rich owner parameters.
    #[serde(default)]
    parameter_schema: Option<Value>,
    /// Required for every effectful route in V3; unavailable to V1/V2.
    #[serde(default)]
    owner_schema: Option<PinnedOwnerOperationSchemaV3>,
    /// Missing on unmigrated effect routes. No fallback to old grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_effect_admission: Option<NativeEffectAdmissionV1>,
    /// An owner-authored transport binding for its sole literal input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_command_input_port: Option<PortId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_command_scope_path: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustedSchemaRegistrationV3 {
    contract: OperationContract,
    owner_schema: PinnedOwnerOperationSchemaV3,
    /// Owner build identity, not a user-supplied authoring parameter.
    build_id: String,
}

/// The same verified source drives Temporal routing and ChatGPT discovery.
/// Schema presence alone never authorizes an owner call or an effect.
pub struct TrustedOwnerCatalog {
    pub routes: TrustedRouteCatalog,
    pub parameter_schemas: BTreeMap<OperationRef, Value>,
    /// Trusted installation, not a request-provided or self-sealed schema.
    owner_schemas: BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>,
    schema_contracts: ContractCatalog,
    /// Exact owner build that published the schema. Runtime deployment must
    /// separately attest that it is the build polling the relevant queue.
    schema_build_ids: BTreeMap<OperationRef, String>,
    // Derived exclusively from the same immutable owner export entries,
    // never from a second editable registry or an authoring request.
    native_policy_operations: BTreeSet<OperationRef>,
}

/// A catalog entry is a *declaration*, not evidence of a polling worker or a
/// successful Temporal execution. In particular a pure owner schema is useful
/// for typed authoring without creating a runnable owner route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustedDeclarationKindV1 {
    SchemaOnlyPure,
    PinnedRoute,
}

/// Runtime/History evidence must be supplied by an independent execution
/// probe. The trust-root reader is deliberately incapable of upgrading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeProofV1 {
    NotAssessed,
}

/// A catalog pin is a trusted declaration, never evidence of a live worker.
/// Runtime evidence has no positive variant here: only an independent reader
/// of the installed process and Temporal server may attest those gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessEvidenceStateV1 {
    PinnedInTrustedCatalog,
    NotPresent,
    NotAssessed,
}

/// A coarse user-visible stage must never be inferred from schema or route
/// pins alone. Only an independent runtime verifier can advance beyond
/// `Declared`; this catalog produces that conservative state exclusively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationReadinessStageV1 {
    Declared,
    OwnerInstalled,
    RuntimeChecked,
    HistoryVerified,
    UserAccepted,
}

/// A pointer to independently checked evidence, not the evidence itself.
/// A caller-supplied URL/hash can never upgrade a stage: the independent
/// verifier must bind these fields to the exact installed operation/owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimeEvidenceLocatorV1 {
    pub evidence_uri: String,
    pub observed_at_unix_seconds: i64,
    pub source_sha: String,
    pub owner_build_id: String,
    pub parent_workflow_id: String,
    pub parent_server_run_id: String,
    pub plan_hash: String,
    pub owner_receipt_hash: Option<String>,
}

/// Independent readiness dimensions for one exact operation revision. This
/// read-only catalog projection intentionally cannot certify a live Start,
/// server History, owner receipt or candidate-specific user acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OperationReadinessProjectionV1 {
    pub schema_revision: u16,
    pub contract_pin: ReadinessEvidenceStateV1,
    pub owner_dto_pin: ReadinessEvidenceStateV1,
    pub route_pin: ReadinessEvidenceStateV1,
    pub installed_owner_runtime: ReadinessEvidenceStateV1,
    pub direct_executable: ReadinessEvidenceStateV1,
    pub temporal_server_history: ReadinessEvidenceStateV1,
    pub owner_receipt: ReadinessEvidenceStateV1,
    pub authenticated_user_start: ReadinessEvidenceStateV1,
    pub user_accepted: ReadinessEvidenceStateV1,
}

impl OperationReadinessProjectionV1 {
    fn from_catalog_pins(owner_dto_pinned: bool, route_pinned: bool) -> Self {
        use ReadinessEvidenceStateV1 as S;
        Self {
            schema_revision: 1,
            contract_pin: S::PinnedInTrustedCatalog,
            owner_dto_pin: if owner_dto_pinned {
                S::PinnedInTrustedCatalog
            } else {
                S::NotPresent
            },
            route_pin: if route_pinned {
                S::PinnedInTrustedCatalog
            } else {
                S::NotPresent
            },
            installed_owner_runtime: S::NotAssessed,
            direct_executable: S::NotAssessed,
            temporal_server_history: S::NotAssessed,
            owner_receipt: S::NotAssessed,
            authenticated_user_start: S::NotAssessed,
            user_accepted: S::NotAssessed,
        }
    }
}

/// Safe, typed projection of an independently installed catalog. It carries
/// the actual pinned port/artifact/effect contract, while its readiness claim
/// is explicitly limited to structural trust-root evidence.
#[derive(Debug, Clone, Serialize)]
pub struct TrustedOperationDeclarationV1 {
    pub schema_revision: u16,
    pub contract: OperationContract,
    pub contract_hash: ContractHash,
    pub declaration: TrustedDeclarationKindV1,
    /// Absent for historical route catalogs without a V3 owner DTO pin.
    pub owner_schema_hash: Option<ContractHash>,
    /// Identity of the owner build that published a V3 DTO descriptor, not a
    /// runtime attestation that the same build is currently polling.
    pub owner_schema_build_id: Option<String>,
    pub runtime_proof: RuntimeProofV1,
}

/// Separate additive output: do not change the existing V1 declaration wire
/// shape or reinterpret old clients as accepting an expanded schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrustedOperationReadinessV1 {
    pub schema_revision: u16,
    pub operation: OperationRef,
    pub stage: OperationReadinessStageV1,
    /// Declared native command capability, not authorization or live readiness.
    pub native_start_mode: NativeStartModeV1,
    pub contract_hash: ContractHash,
    pub owner_schema_hash: Option<ContractHash>,
    pub owner_schema_build_id: Option<String>,
    pub evidence: OperationReadinessProjectionV1,
    /// None means no independently verified runtime provenance was supplied
    /// by this read-only catalog projection. Never substitute a catalog path.
    pub runtime_evidence: Option<RuntimeEvidenceLocatorV1>,
}

#[derive(Debug, Serialize)]
pub struct OwnerSchemaAuditV1 {
    pub schema_revision: u16,
    pub status: OwnerSchemaAuditStatusV1,
    pub operations: Vec<AuditedOwnerOperationV1>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerSchemaAuditStatusV1 {
    StructurallyValidOnly,
}

#[derive(Debug, Serialize)]
pub struct AuditedOwnerOperationV1 {
    pub operation: OperationRef,
    pub owner: OperationOwnerId,
    pub build_id: String,
    pub contract_hash: ContractHash,
    pub schema_hash: ContractHash,
    pub route_declared: bool,
    pub inputs: BTreeMap<PortId, AuditedOwnerDtoV1>,
    pub outputs: BTreeMap<PortId, AuditedOwnerDtoV1>,
    pub failure: AuditedOwnerDtoV1,
}

#[derive(Debug, Serialize)]
pub struct AuditedOwnerDtoV1 {
    pub schema_id: ArtifactTypeId,
    pub revision: u32,
    pub format: OwnerDtoDescriptorFormatV3,
}

impl From<&OwnerDtoDescriptorV3> for AuditedOwnerDtoV1 {
    fn from(descriptor: &OwnerDtoDescriptorV3) -> Self {
        Self {
            schema_id: descriptor.schema_id.clone(),
            revision: descriptor.revision,
            format: descriptor.format,
        }
    }
}

/// Assemble exact native owner exports without installing a trust root.
/// The caller supplies the versioned expected inventory; this provider-free
/// layer verifies the complete typed routes, descriptors and immutable build.
pub fn assemble_v3_owner_catalog(
    documents: &[Vec<u8>],
    expected: &[OperationRef],
    build_id: &str,
) -> Result<Vec<u8>> {
    validate_build_id(build_id)?;
    let required: BTreeSet<_> = expected.iter().cloned().collect();
    anyhow::ensure!(
        !required.is_empty() && required.len() == expected.len(),
        "expected owner catalog inventory must be nonempty and unique"
    );
    anyhow::ensure!(
        !documents.is_empty() && documents.len() <= required.len(),
        "invalid native owner export count"
    );
    let mut entries = BTreeMap::new();
    for document in documents {
        anyhow::ensure!(
            document.len() as u64 <= MAX_CATALOG_BYTES,
            "native owner export exceeds catalog size limit: {} bytes (limit {})",
            document.len(),
            MAX_CATALOG_BYTES
        );
        let config: TrustedCatalogFileV1 =
            serde_json::from_value(decode_unique_schema_json(document)?)?;
        anyhow::ensure!(
            config.schema_revision == 3
                && !config.entries.is_empty()
                && config.schema_entries.is_empty(),
            "complete native catalog requires nonempty V3 routed exports"
        );
        for entry in config.entries {
            let operation = entry.contract.reference.clone();
            anyhow::ensure!(
                required.contains(&operation),
                "unexpected native owner operation {}@{}",
                operation.id.as_str(),
                operation.revision
            );
            anyhow::ensure!(
                entry.route.build_id == build_id,
                "native owner build differs for {}@{}",
                operation.id.as_str(),
                operation.revision
            );
            anyhow::ensure!(
                entries.insert(operation.clone(), entry).is_none(),
                "duplicate native owner operation {}@{}",
                operation.id.as_str(),
                operation.revision
            );
        }
    }
    let actual: BTreeSet<_> = entries.keys().cloned().collect();
    let missing: Vec<_> = required
        .difference(&actual)
        .map(|operation| format!("{}@{}", operation.id.as_str(), operation.revision))
        .collect();
    anyhow::ensure!(
        missing.is_empty(),
        "missing native owner operations: {}",
        missing.join(", ")
    );
    let bytes = serde_json::to_vec(&serde_json::json!({
        "schema_revision": 3,
        "entries": entries.into_values().collect::<Vec<_>>(),
    }))?;
    // The existing loader checks exact contract hashes, owner/schema pins,
    // descriptors, route shape and the native catalog's byte limit.
    let report = audit_v3_owner_schemas(&bytes, expected)?;
    anyhow::ensure!(
        report.operations.len() == required.len()
            && report
                .operations
                .iter()
                .all(|row| row.route_declared && row.build_id == build_id),
        "assembled catalog lacks complete immutable native routes"
    );
    Ok(bytes)
}

/// Apply the installation checks to a candidate manifest without making it a
/// trust root. The returned report exposes neither raw schemas nor routes.
pub fn audit_v3_owner_schemas(
    data: &[u8],
    required: &[OperationRef],
) -> Result<OwnerSchemaAuditV1> {
    let catalog = decode_trusted_catalog(data)?;
    audit_native_authoring(&catalog)?;
    anyhow::ensure!(
        !catalog.owner_schemas.is_empty(),
        "owner schema audit requires a structural V3 catalog"
    );
    for operation in required {
        anyhow::ensure!(
            catalog.owner_schemas.contains_key(operation),
            "missing structural schema for {}@{}",
            operation.id.as_str(),
            operation.revision
        );
    }
    let operations = catalog
        .owner_schemas
        .iter()
        .map(|(operation, pin)| {
            let schema = &pin.schema;
            AuditedOwnerOperationV1 {
                operation: operation.clone(),
                owner: schema.owner.clone(),
                build_id: catalog.schema_build_ids[operation].clone(),
                contract_hash: schema.v2_contract_fingerprint.clone(),
                schema_hash: pin.fingerprint.clone(),
                route_declared: catalog.routes.catalog().contract(operation).is_some(),
                inputs: schema
                    .inputs
                    .iter()
                    .map(|(port, dto)| (port.clone(), dto.into()))
                    .collect(),
                outputs: schema
                    .outputs
                    .iter()
                    .map(|(port, dto)| (port.clone(), dto.into()))
                    .collect(),
                failure: (&schema.failure).into(),
            }
        })
        .collect();
    Ok(OwnerSchemaAuditV1 {
        schema_revision: 1,
        status: OwnerSchemaAuditStatusV1::StructurallyValidOnly,
        operations,
    })
}

/// Offline release audit: exercise the common compiler automatically for
/// every routed contract, even when the owner is not yet native-Start-ready.
/// Empty JSON objects here are structural probes, not valid business DTOs.
/// No owner activity, Start, policy recording or live readiness is implied.
fn audit_native_authoring(catalog: &TrustedOwnerCatalog) -> Result<()> {
    use operation_protocol::{
        compile_unadmitted_inline_recipe, InlinePureRecipe, InlinePureRecipeError,
        InlinePureRecipeStep, InlinePureSource,
    };

    for contract in catalog.routes.catalog().contracts() {
        let mut recipe = InlinePureRecipe {
            steps: vec![InlinePureRecipeStep {
                id: "audit".into(),
                operation: contract.reference.clone(),
                inputs: contract
                    .inputs
                    .keys()
                    .map(|port| {
                        (
                            port.clone(),
                            InlinePureSource::Literal {
                                payload: b"{}".to_vec(),
                            },
                        )
                    })
                    .collect(),
                after: BTreeSet::new(),
            }],
        };
        let compile = |recipe: &InlinePureRecipe| {
            compile_unadmitted_inline_recipe(
                &catalog.routes,
                "catalog-audit",
                "00000000-0000-4000-8000-000000000001",
                recipe,
            )
        };
        let (run, _) = compile(&recipe).with_context(|| {
            format!(
                "native structural authoring failed for {}@{}",
                contract.reference.id.as_str(),
                contract.reference.revision
            )
        })?;
        anyhow::ensure!(
            run.plan.allowed_effects == contract.effects
                && run.plan.nodes[0].permitted_effects == contract.effects
                && run.plan.nodes[0].outputs.keys().eq(contract.outputs.keys()),
            "native structural authoring differs from registered contract"
        );
        // Each exact contract must reject missing or extra input ports.
        if let Some(port) = contract.inputs.keys().next() {
            recipe.steps[0].inputs.remove(port);
        } else {
            recipe.steps[0].inputs.insert(
                "unexpected".into(),
                InlinePureSource::Literal {
                    payload: b"{}".to_vec(),
                },
            );
        }
        anyhow::ensure!(
            matches!(compile(&recipe), Err(InlinePureRecipeError::InvalidBinding)),
            "native structural authoring accepted mismatched input ports"
        );
    }
    Ok(())
}

impl TrustedOwnerCatalog {
    /// Classify support from an installed route, not from operation names or
    /// effect prefixes. This does not evaluate the user's installed policy.
    pub fn native_start_mode(&self, operation: &OperationRef) -> Option<NativeStartModeV1> {
        let Some(contract) = self.routes.catalog().contract(operation) else {
            return self
                .schema_contracts
                .contract(operation)
                .map(|_| NativeStartModeV1::Unavailable);
        };
        Some(
            if contract.effects.is_empty() && contract.idempotency == IdempotencyPolicy::Pure {
                NativeStartModeV1::Pure
            } else if self.native_policy_operations.contains(operation) {
                NativeStartModeV1::InstalledPolicy
            } else {
                NativeStartModeV1::Unavailable
            },
        )
    }

    /// Read one trusted, source-declared operation; `None` means it is absent
    /// from this installation (not that it is absent from the planning matrix).
    /// Neither a declaration nor a structural V3 schema authorizes Start.
    pub fn operation_declaration(
        &self,
        operation: &OperationRef,
    ) -> Result<Option<TrustedOperationDeclarationV1>> {
        let route = self.routes.catalog().contract(operation);
        let schema_only = self.schema_contracts.contract(operation);
        let Some(contract) = route.or(schema_only) else {
            return Ok(None);
        };
        let declaration = if route.is_some() {
            TrustedDeclarationKindV1::PinnedRoute
        } else {
            TrustedDeclarationKindV1::SchemaOnlyPure
        };
        Ok(Some(TrustedOperationDeclarationV1 {
            schema_revision: TRUSTED_DECLARATION_SCHEMA_REVISION_V1,
            contract: contract.clone(),
            contract_hash: contract.fingerprint()?,
            declaration,
            owner_schema_hash: self
                .owner_schemas
                .get(operation)
                .map(|pin| pin.fingerprint.clone()),
            owner_schema_build_id: self.schema_build_ids.get(operation).cloned(),
            runtime_proof: RuntimeProofV1::NotAssessed,
        }))
    }

    /// Project the exact contract/build pins without upgrading readiness.
    /// A physical runtime verifier must return its own evidence record; this
    /// method has no path for fabricating live owner or History evidence.
    pub fn operation_readiness(
        &self,
        operation: &OperationRef,
    ) -> Result<Option<TrustedOperationReadinessV1>> {
        let Some(declaration) = self.operation_declaration(operation)? else {
            return Ok(None);
        };
        Ok(Some(TrustedOperationReadinessV1 {
            schema_revision: 1,
            operation: declaration.contract.reference,
            stage: OperationReadinessStageV1::Declared,
            native_start_mode: self
                .native_start_mode(operation)
                .context("registered operation must have a native Start classification")?,
            contract_hash: declaration.contract_hash,
            owner_schema_hash: declaration.owner_schema_hash,
            owner_schema_build_id: declaration.owner_schema_build_id,
            evidence: OperationReadinessProjectionV1::from_catalog_pins(
                self.owner_schemas.contains_key(operation),
                self.routes.catalog().contract(operation).is_some(),
            ),
            runtime_evidence: None,
        }))
    }

    pub fn operation_readiness_declarations(&self) -> Result<Vec<TrustedOperationReadinessV1>> {
        self.operation_declarations()?
            .iter()
            .map(|decl| {
                self.operation_readiness(&decl.contract.reference)?
                    .context("registered operation must have trusted readiness projection")
            })
            .collect()
    }

    /// Discover every declaration from the same trusted catalog used by
    /// Temporal. A stable operation-id ordering makes a wire projection
    /// deterministic across deployments and independent of file entry order.
    pub fn operation_declarations(&self) -> Result<Vec<TrustedOperationDeclarationV1>> {
        let mut operations = BTreeMap::new();
        for contract in self
            .routes
            .catalog()
            .contracts()
            .chain(self.schema_only_contracts())
        {
            let reference = &contract.reference;
            let declaration = self
                .operation_declaration(reference)?
                .expect("registered catalog contract must be discoverable");
            anyhow::ensure!(
                operations.insert(reference.clone(), declaration).is_none(),
                "duplicate trusted operation declaration"
            );
        }
        Ok(operations.into_values().collect())
    }

    /// Pure owner contracts whose V3 structural schema was independently
    /// installed without an effectful Temporal Child route. Discovery does
    /// not create a route, prove a live owner, or authorize execution.
    /// Route-backed contracts remain available through `routes.catalog()`.
    pub fn schema_only_contracts(&self) -> impl Iterator<Item = &OperationContract> {
        self.schema_contracts.contracts().filter(|contract| {
            self.routes
                .catalog()
                .contract(&contract.reference)
                .is_none()
        })
    }

    pub fn owner_schema(&self, operation: &OperationRef) -> Option<&PinnedOwnerOperationSchemaV3> {
        self.owner_schemas.get(operation)
    }

    pub fn owner_schema_build_id(&self, operation: &OperationRef) -> Option<&str> {
        self.schema_build_ids.get(operation).map(String::as_str)
    }

    /// Verify the independently installed subset for one compiled owner.
    /// Other owners may coexist in the same root-owned catalog; no caller
    /// route can bind this owner's identity or queue to a foreign build.
    pub fn verify_compiled_owner_routes(
        &self,
        compiled: &TrustedRouteCatalog,
        schemas: &BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>,
    ) -> Result<()> {
        let contracts: Vec<_> = compiled.catalog().contracts().collect();
        let first = contracts
            .first()
            .context("compiled owner catalog is empty")?;
        let owner = first.owner.clone();
        let first_route = compiled
            .trusted_snapshot_for([&first.reference])?
            .into_iter()
            .next()
            .context("compiled owner route is missing")?;
        let queue = &first_route.task_queue;
        anyhow::ensure!(
            contracts.len() == schemas.len(),
            "compiled owner route/schema inventory differs"
        );
        for contract in contracts {
            let route = compiled
                .trusted_snapshot_for([&contract.reference])?
                .into_iter()
                .next()
                .context("compiled owner route is missing")?;
            anyhow::ensure!(
                contract.owner == owner && &route.task_queue == queue,
                "compiled catalog must represent exactly one owner queue"
            );
            schemas
                .get(&contract.reference)
                .context("compiled owner schema is missing")?
                .validate(contract)?;
        }
        let mut installed = 0usize;
        for contract in self.routes.catalog().contracts() {
            let route = self
                .routes
                .trusted_snapshot_for([&contract.reference])?
                .into_iter()
                .next()
                .context("installed owner route is missing")?;
            if contract.owner != owner && &route.task_queue != queue {
                continue;
            }
            let local = compiled
                .catalog()
                .contract(&contract.reference)
                .context("installed owner queue assigned an operation absent from this build")?;
            let local_route = compiled
                .trusted_snapshot_for([&contract.reference])?
                .into_iter()
                .next()
                .context("compiled owner route is missing")?;
            anyhow::ensure!(
                local == contract && local_route == route,
                "installed owner route differs from the compiled contract or build"
            );
            self.verify_caller_schema(
                &contract.reference,
                schemas
                    .get(&contract.reference)
                    .context("compiled owner schema is missing")?,
            )?;
            installed += 1;
        }
        anyhow::ensure!(
            installed > 0,
            "trusted catalog contains no route for this owner"
        );
        Ok(())
    }

    /// Caller schema can only be checked against a separately installed
    /// owner schema. This method does not grant execution or validate an
    /// input payload: actual DTO payload validation remains owner-local.
    pub fn verify_caller_schema(
        &self,
        operation: &OperationRef,
        caller: &PinnedOwnerOperationSchemaV3,
    ) -> Result<()> {
        let trusted = self
            .owner_schemas
            .get(operation)
            .context("no authoritative owner structural schema installed for this operation")?;
        let contract = self
            .schema_contracts
            .contract(operation)
            .context("missing installed owner contract")?;
        caller
            .verify_against_trusted_owner(trusted, contract)
            .context("caller owner schema differs from trusted installation")
    }
}

/// A pure worker compiles this once for export or installation. Its route
/// pins and schema pins always come from the same owner inputs.
pub struct CompiledPureOwner {
    routes: TrustedRouteCatalog,
    schemas: BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>,
}

impl CompiledPureOwner {
    pub fn new(
        owner: &str,
        queue: &str,
        build_id: &str,
        contracts: ContractCatalog,
        schemas: BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>,
    ) -> Result<Self> {
        validate_build_id(build_id)?;
        anyhow::ensure!(
            !schemas.is_empty() && schemas.len() == contracts.contracts().count(),
            "expected one schema per compiled operation for {owner}"
        );
        let mut routes = TrustedRouteCatalog::default();
        for contract in contracts.contracts() {
            anyhow::ensure!(
                contract.owner.as_str() == owner
                    && contract.idempotency == IdempotencyPolicy::Pure
                    && contract.effects.is_empty(),
                "unexpected owner or effect in pure operation {:?}",
                contract.reference
            );
            schemas
                .get(&contract.reference)
                .with_context(|| format!("missing schema for {:?}", contract.reference))?
                .validate(contract)?;
            routes.register(
                contract.clone(),
                PinnedOwnerRouteV1 {
                    operation: contract.reference.clone(),
                    owner: contract.owner.clone(),
                    contract_hash: contract.fingerprint()?,
                    workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_owned(),
                    task_queue: queue.to_owned(),
                    build_id: build_id.to_owned(),
                },
            )?;
        }
        Ok(Self { routes, schemas })
    }

    /// Retain the combined routes when a deployment supplies a trust root.
    pub fn into_routes(self, path: Option<&Path>) -> Result<TrustedRouteCatalog> {
        let Some(path) = path else {
            return Ok(self.routes);
        };
        let bundle = load_trusted_owner_bundle(path)?;
        bundle.verify_compiled_owner_routes(&self.routes, &self.schemas)?;
        Ok(bundle.routes)
    }

    pub fn document(&self) -> Result<Value> {
        let mut entries = Vec::with_capacity(self.schemas.len());
        for contract in self.routes.catalog().contracts() {
            let route = self
                .routes
                .trusted_snapshot_for([&contract.reference])?
                .into_iter()
                .next()
                .context("missing compiled route")?;
            entries.push(serde_json::json!({
                "contract": contract,
                "route": route,
                "parameter_schema": {"type": "object", "additionalProperties": false},
                "owner_schema": self.schemas[&contract.reference],
            }));
        }
        Ok(serde_json::json!({"schema_revision": 3, "entries": entries}))
    }
}

fn validate_build_id(build_id: &str) -> Result<()> {
    anyhow::ensure!(
        build_id.len() == 40
            && build_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build_id.bytes().any(|byte| byte != b'0'),
        "owner build_id must be a nonzero immutable 40-hex source SHA"
    );
    Ok(())
}

/// Only the trusted installation boundary decodes Protobuf descriptors.
/// The provider-neutral operation_protocol can transport their bounded,
/// fingerprinted bytes but must not pull in the Protobuf SDK transitively.
/// This verifies wire descriptor syntax and declared type identity, NOT the
/// owner's implementation or a runtime permission to execute effects.
fn verify_installed_protobuf_descriptors(pin: &PinnedOwnerOperationSchemaV3) -> Result<()> {
    for descriptor in pin
        .schema
        .inputs
        .values()
        .chain(pin.schema.outputs.values())
        .chain(std::iter::once(&pin.schema.failure))
    {
        if descriptor.format != OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet {
            continue;
        }
        let descriptors = FileDescriptorSet::decode(descriptor.descriptor_bytes.as_slice())
            .context("trusted owner Protobuf descriptor is not a decodable FileDescriptorSet")?;
        anyhow::ensure!(
            !descriptors.file.is_empty(),
            "trusted owner Protobuf FileDescriptorSet cannot be empty"
        );
        for file in descriptors.file {
            anyhow::ensure!(
                file.name.as_deref().is_some_and(|name| !name.is_empty())
                    && (!file.message_type.is_empty() || !file.enum_type.is_empty()),
                "trusted owner Protobuf descriptor must name a file with declared types"
            );
            anyhow::ensure!(
                file.message_type
                    .iter()
                    .all(|message| message.name.as_deref().is_some_and(|name| !name.is_empty())),
                "trusted owner Protobuf message type must have a name"
            );
            anyhow::ensure!(
                file.enum_type.iter().all(|enumeration| {
                    enumeration
                        .name
                        .as_deref()
                        .is_some_and(|name| !name.is_empty())
                        && !enumeration.value.is_empty()
                }),
                "trusted owner Protobuf enum type must be named with variants"
            );
        }
    }
    Ok(())
}

fn register_trusted_entry(
    catalog: &mut TrustedRouteCatalog,
    entry: TrustedRegistrationV1,
) -> Result<()> {
    let route = &entry.route;
    anyhow::ensure!(
        route.workflow_type == OWNER_OPERATION_CHILD_TYPE_V1,
        "all independent owner queues must register the same typed owner Workflow Type"
    );
    anyhow::ensure!(
        route.task_queue != OPERATION_DAG_PARENT_QUEUE
            && route.task_queue != OPERATION_DAG_PARENT_QUEUE_V2,
        "owner child must never poll the DAG parent Task Queue"
    );
    validate_build_id(&route.build_id)?;
    let operation = entry.contract.reference.clone();
    catalog.register(entry.contract, entry.route)?;
    if let Some(port) = entry.native_command_input_port {
        catalog.register_native_command_input(&operation, port)?;
    }
    if let Some(path) = entry.native_command_scope_path {
        catalog.register_native_command_scope_path(&operation, path)?;
    }
    Ok(())
}

pub fn load_trusted_owner_catalog(path: &Path) -> Result<TrustedRouteCatalog> {
    Ok(load_trusted_owner_bundle(path)?.routes)
}

pub fn load_trusted_owner_bundle(path: &Path) -> Result<TrustedOwnerCatalog> {
    anyhow::ensure!(
        path.is_absolute(),
        "trusted route catalog path must be absolute"
    );
    validate_config_file_trust(path)?;
    let data = std::fs::read(path)
        .with_context(|| format!("read operator-owned route catalog {}", path.display()))?;
    decode_trusted_catalog(&data)
}

fn decode_trusted_catalog(data: &[u8]) -> Result<TrustedOwnerCatalog> {
    anyhow::ensure!(
        data.len() as u64 <= MAX_CATALOG_BYTES,
        "owner catalog exceeds the size limit: {} bytes (limit {})",
        data.len(),
        MAX_CATALOG_BYTES
    );
    let raw = decode_unique_schema_json(data).context("decode owner catalog as unique-key JSON")?;
    let config: TrustedCatalogFileV1 =
        serde_json::from_value(raw).context("decode trusted owner route catalog")?;
    anyhow::ensure!(
        (1..=3).contains(&config.schema_revision),
        "unsupported trusted route catalog version"
    );
    anyhow::ensure!(
        !config.entries.is_empty()
            || (config.schema_revision == 3 && !config.schema_entries.is_empty()),
        "trusted owner catalog is empty"
    );
    anyhow::ensure!(
        config.schema_revision == 3 || config.schema_entries.is_empty(),
        "standalone pure owner schemas require trusted catalog v3"
    );
    let mut catalog = TrustedRouteCatalog::default();
    let mut parameter_schemas = BTreeMap::new();
    let mut owner_schemas = BTreeMap::new();
    let mut schema_contracts = ContractCatalog::default();
    let mut schema_build_ids = BTreeMap::new();
    let mut native_policy_operations = BTreeSet::new();
    for entry in config.entries {
        let operation = entry.contract.reference.clone();
        if let Some(admission) = entry.native_effect_admission {
            anyhow::ensure!(
                config.schema_revision == 3
                    && admission == NativeEffectAdmissionV1::LocalPolicyV1
                    && !entry.contract.effects.is_empty()
                    && entry.contract.idempotency != IdempotencyPolicy::Pure,
                "local native policy requires a V3 routed effect contract"
            );
            native_policy_operations.insert(operation.clone());
        }
        anyhow::ensure!(
            entry.native_command_input_port.is_none()
                || (config.schema_revision == 3 && native_policy_operations.contains(&operation)),
            "native command input binding requires a V3 local-policy owner"
        );
        if config.schema_revision == 1 {
            anyhow::ensure!(
                entry.parameter_schema.is_none(),
                "v1 owner routes cannot declare parameter schemas"
            );
        } else {
            let schema = entry
                .parameter_schema
                .as_ref()
                .context("v2 owner must declare its own parameter schema")?;
            anyhow::ensure!(
                schema.get("type").and_then(Value::as_str) == Some("object"),
                "owner parameter schema must describe an object"
            );
        }
        if config.schema_revision < 3 {
            anyhow::ensure!(
                entry.owner_schema.is_none(),
                "historical trusted catalogs cannot claim v3 structural owner schemas"
            );
        } else {
            let pinned = entry
                .owner_schema
                .as_ref()
                .context("v3 owner route must provide independently installed structural schema")?;
            pinned
                .validate(&entry.contract)
                .context("v3 effectful owner schema does not match installed contract")?;
            verify_installed_protobuf_descriptors(pinned)?;
            schema_contracts.register_contract(entry.contract.clone())?;
            anyhow::ensure!(
                owner_schemas
                    .insert(operation.clone(), pinned.clone())
                    .is_none(),
                "duplicate trusted owner structural schema"
            );
            schema_build_ids.insert(operation.clone(), entry.route.build_id.clone());
        }
        if let Some(schema) = &entry.parameter_schema {
            parameter_schemas.insert(operation, schema.clone());
        }
        register_trusted_entry(&mut catalog, entry)?;
    }
    for entry in config.schema_entries {
        validate_build_id(&entry.build_id)?;
        anyhow::ensure!(
            entry.contract.idempotency == IdempotencyPolicy::Pure
                && entry.contract.effects.is_empty(),
            "standalone schema registration is only for pure owners; effectful owners require a checked child route"
        );
        entry
            .owner_schema
            .validate(&entry.contract)
            .context("v3 standalone owner schema does not match installed pure contract")?;
        verify_installed_protobuf_descriptors(&entry.owner_schema)?;
        let operation = entry.contract.reference.clone();
        schema_contracts.register_contract(entry.contract)?;
        schema_build_ids.insert(operation.clone(), entry.build_id);
        anyhow::ensure!(
            owner_schemas
                .insert(operation, entry.owner_schema)
                .is_none(),
            "duplicate trusted owner structural schema"
        );
    }
    Ok(TrustedOwnerCatalog {
        routes: catalog,
        parameter_schemas,
        owner_schemas,
        schema_contracts,
        schema_build_ids,
        native_policy_operations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        ArtifactTypeId, IdempotencyPolicy, OperationId, OperationOwnerId, OperationRef,
        OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3, OwnerOperationSchemaV3,
        OWNER_SCHEMA_ATTESTATION_REVISION_V3,
    };
    use serde_json::json;
    use std::collections::{BTreeMap, BTreeSet};

    fn registered_test_owner() -> TrustedRegistrationV1 {
        let contract = OperationContract {
            reference: OperationRef {
                id: OperationId::from("test.owner.pure"),
                revision: 1,
            },
            owner: OperationOwnerId::from("test-owner"),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::new(),
            idempotency: IdempotencyPolicy::Pure,
        };
        let route = PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_string(),
            task_queue: "alegria-test-owner-v1".to_string(),
            build_id: "0123456789abcdef0123456789abcdef01234567".to_string(),
        };
        TrustedRegistrationV1 {
            contract,
            route,
            parameter_schema: None,
            owner_schema: None,
            native_effect_admission: None,
            native_command_input_port: None,
            native_command_scope_path: None,
        }
    }

    fn manifest(revision: u16, schema: Option<Value>) -> Vec<u8> {
        let entry = registered_test_owner();
        let mut record = json!({"contract":entry.contract,"route":entry.route});
        if let Some(schema) = schema {
            record["parameter_schema"] = schema;
        }
        serde_json::to_vec(&json!({"schema_revision":revision,"entries":[record]})).unwrap()
    }

    #[test]
    fn pure_owner_export_requires_exact_schema_and_effect_free_contract() {
        let entry = registered_test_owner();
        let compile = |owner: &str, contract: &OperationContract, schemas| {
            let mut catalog = ContractCatalog::default();
            catalog.register_contract(contract.clone()).unwrap();
            CompiledPureOwner::new(
                owner,
                &entry.route.task_queue,
                &entry.route.build_id,
                catalog,
                schemas,
            )
        };
        let contract = &entry.contract;
        let owner = contract.owner.as_str();
        let schemas = BTreeMap::from([(contract.reference.clone(), pinned_schema(contract))]);
        let valid = compile(owner, contract, schemas.clone()).unwrap();
        let bytes = serde_json::to_vec(&valid.document().unwrap()).unwrap();
        decode_trusted_catalog(&bytes)
            .unwrap()
            .verify_compiled_owner_routes(&valid.routes, &valid.schemas)
            .unwrap();

        assert!(compile(owner, contract, BTreeMap::new()).is_err());
        assert!(compile("other", contract, schemas.clone()).is_err());
        let mut other = contract.clone();
        other.reference.revision += 1;
        assert!(compile(owner, &other, schemas).is_err());
        let foreign = BTreeMap::from([(contract.reference.clone(), pinned_schema(&other))]);
        assert!(compile(owner, contract, foreign).is_err());

        let mut write = contract.clone();
        write.effects.insert("test.new_effect".into());
        write.idempotency = IdempotencyPolicy::Idempotent;
        let matching = BTreeMap::from([(write.reference.clone(), pinned_schema(&write))]);
        assert!(compile(owner, &write, matching).is_err());
    }

    #[test]
    fn compiled_owner_route_must_match_installed_build_and_schema() {
        let entry = registered_test_owner();
        let pin = pinned_schema(&entry.contract);
        let schemas = BTreeMap::from([(entry.contract.reference.clone(), pin.clone())]);
        let mut compiled = TrustedRouteCatalog::default();
        compiled
            .register(entry.contract.clone(), entry.route.clone())
            .unwrap();
        let manifest = |route: &PinnedOwnerRouteV1| {
            serde_json::to_vec(&json!({
                "schema_revision": 3,
                "entries": [{
                    "contract": entry.contract,
                    "route": route,
                    "parameter_schema": {"type":"object","additionalProperties":false},
                    "owner_schema": pin,
                }]
            }))
            .unwrap()
        };
        let matching = decode_trusted_catalog(&manifest(&entry.route)).unwrap();
        matching
            .verify_compiled_owner_routes(&compiled, &schemas)
            .unwrap();
        let mut wrong = entry.route.clone();
        wrong.build_id = "a".repeat(40);
        let different_build = decode_trusted_catalog(&manifest(&wrong)).unwrap();
        assert!(different_build
            .verify_compiled_owner_routes(&compiled, &schemas)
            .is_err());
        assert!(matching
            .verify_compiled_owner_routes(&compiled, &BTreeMap::new())
            .is_err());
        assert!(matching
            .verify_compiled_owner_routes(&TrustedRouteCatalog::default(), &schemas)
            .is_err());
    }

    #[test]
    fn catalog_accepts_growth_beyond_old_limit_and_bounds_decode() {
        let mut bytes = manifest(2, Some(json!({"type":"object"})));
        bytes.resize(4 * 1024 * 1024 + 1, b' ');
        assert!(decode_trusted_catalog(&bytes).is_ok());
        bytes.resize(MAX_CATALOG_BYTES as usize, b' ');
        assert!(decode_trusted_catalog(&bytes).is_ok());
        bytes.push(b' ');
        let error = decode_trusted_catalog(&bytes).err().unwrap();
        assert!(error
            .to_string()
            .contains("owner catalog exceeds the size limit"));
    }

    #[test]
    fn catalog_rejects_duplicate_keys_inside_parameter_schema() {
        let original = manifest(2, Some(json!({"type":"object"})));
        assert!(decode_trusted_catalog(&original).is_ok());
        let ambiguous = String::from_utf8(original).unwrap().replacen(
            "\"type\":\"object\"",
            "\"type\":\"array\",\"type\":\"object\"",
            1,
        );
        let error = decode_trusted_catalog(ambiguous.as_bytes()).err().unwrap();
        assert!(format!("{error:#}").contains("duplicate"));
    }

    fn pinned_schema(contract: &OperationContract) -> PinnedOwnerOperationSchemaV3 {
        OwnerOperationSchemaV3 {
            schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            v2_contract_fingerprint: contract.fingerprint().unwrap(),
            inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            failure: OwnerDtoDescriptorV3 {
                schema_id: ArtifactTypeId::from("test.owner.infallible"),
                revision: 1,
                format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
                descriptor_bytes: b"false".to_vec(),
            },
        }
        .seal(contract)
        .unwrap()
    }

    #[test]
    fn native_admission_is_derived_from_registered_contract_not_effect_names() {
        let mut entry = registered_test_owner();
        let pure = entry.contract.clone();
        let export = |entry: &TrustedRegistrationV1,
                      capability: Option<NativeEffectAdmissionV1>| {
            let mut record = json!({
                "contract": entry.contract,
                "route": entry.route,
                "parameter_schema": {"type": "object"},
                "owner_schema": pinned_schema(&entry.contract),
            });
            if let Some(capability) = capability {
                record["native_effect_admission"] = json!(capability);
            }
            serde_json::to_vec(&json!({"schema_revision": 3, "entries": [record]})).unwrap()
        };
        let local = Some(NativeEffectAdmissionV1::LocalPolicyV1);
        assert!(decode_trusted_catalog(&export(&entry, local)).is_err());
        assert_eq!(
            decode_trusted_catalog(&export(&entry, None))
                .unwrap()
                .native_start_mode(&pure.reference),
            Some(NativeStartModeV1::Pure)
        );
        // A completely new effect and operation ID needs no generic runner
        // changes. The owner must declare capability, and separately be
        // permitted by the installation's policy before any Start.
        entry.contract.reference.id = "test.owner.new_effect".into();
        entry.contract.effects.insert("test.new_effect".into());
        entry.contract.idempotency = IdempotencyPolicy::Idempotent;
        entry.route.operation = entry.contract.reference.clone();
        entry.route.contract_hash = entry.contract.fingerprint().unwrap();
        let operation = entry.contract.reference.clone();
        assert_eq!(
            decode_trusted_catalog(&export(&entry, None))
                .unwrap()
                .native_start_mode(&operation),
            Some(NativeStartModeV1::Unavailable)
        );
        let bytes = export(&entry, local);
        let assembled = assemble_v3_owner_catalog(
            &[bytes],
            std::slice::from_ref(&operation),
            &entry.route.build_id,
        )
        .unwrap();
        assert_eq!(
            decode_trusted_catalog(&assembled)
                .unwrap()
                .native_start_mode(&operation),
            Some(NativeStartModeV1::InstalledPolicy)
        );
        let mut unknown: Value = serde_json::from_slice(&assembled).unwrap();
        unknown["entries"][0]["native_effect_admission"] = json!("unknown_mode");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&unknown).unwrap()).is_err());
        entry.contract.idempotency = IdempotencyPolicy::AtMostOnce;
        entry.route.contract_hash = entry.contract.fingerprint().unwrap();
        assert_eq!(
            decode_trusted_catalog(&export(&entry, local))
                .unwrap()
                .native_start_mode(&operation),
            Some(NativeStartModeV1::InstalledPolicy)
        );
        assert_eq!(
            decode_trusted_catalog(&export(&entry, None))
                .unwrap()
                .native_start_mode(&operation),
            Some(NativeStartModeV1::Unavailable)
        );
    }

    #[test]
    fn native_command_binding_survives_assembly_and_requires_exact_installed_port() {
        let mut entry = registered_test_owner();
        let port = PortId::from("query");
        let input = operation_protocol::ArtifactSchema {
            id: "test.owner.query".into(),
            revision: 1,
        };
        entry.contract.inputs.insert(port.clone(), input.clone());
        entry.contract.effects.insert("test.new_effect".into());
        entry.contract.idempotency = IdempotencyPolicy::AtMostOnce;
        entry.route.contract_hash = entry.contract.fingerprint().unwrap();
        let operation = entry.contract.reference.clone();
        let schema = OwnerOperationSchemaV3 {
            schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
            operation: operation.clone(),
            owner: entry.contract.owner.clone(),
            v2_contract_fingerprint: entry.contract.fingerprint().unwrap(),
            inputs: BTreeMap::from([(
                port.clone(),
                OwnerDtoDescriptorV3 {
                    schema_id: input.id,
                    revision: input.revision,
                    format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
                    descriptor_bytes: br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"target":{"type":"object","properties":{"scope":{"type":"object","properties":{"tenant_id":{"type":"string"},"run_id":{"type":"string"}}}}}}}"#.to_vec(),
                },
            )]),
            outputs: BTreeMap::new(),
            failure: OwnerDtoDescriptorV3 {
                schema_id: "test.owner.failure".into(),
                revision: 1,
                format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
                descriptor_bytes: b"false".to_vec(),
            },
        }
        .seal(&entry.contract)
        .unwrap();
        let document = json!({
            "schema_revision": 3,
            "entries": [{
                "contract": entry.contract,
                "route": entry.route,
                "parameter_schema": {"type": "object"},
                "owner_schema": schema,
                "native_effect_admission": "local_policy_v1",
                "native_command_input_port": port,
                "native_command_scope_path": ["target", "scope"],
            }],
        });
        let assembled = assemble_v3_owner_catalog(
            &[serde_json::to_vec(&document).unwrap()],
            std::slice::from_ref(&operation),
            &entry.route.build_id,
        )
        .unwrap();
        let bundle = decode_trusted_catalog(&assembled).unwrap();
        assert_eq!(bundle.routes.native_command_input(&operation), Some(&port));
        let path = vec!["target".to_owned(), "scope".to_owned()];
        assert_eq!(
            bundle.routes.native_command_scope_path(&operation),
            Some(path.as_slice())
        );
        let mut wrong_path = document.clone();
        wrong_path["entries"][0]["native_command_scope_path"] = json!([""]);
        assert!(decode_trusted_catalog(&serde_json::to_vec(&wrong_path).unwrap()).is_err());
        let mut missing_port = document.clone();
        missing_port["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("native_command_input_port");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&missing_port).unwrap()).is_err());
        let mut wrong = document.clone();
        wrong["entries"][0]["native_command_input_port"] = json!("foreign");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&wrong).unwrap()).is_err());
        let mut missing_policy = document.clone();
        missing_policy["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("native_effect_admission");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&missing_policy).unwrap()).is_err());
    }

    #[test]
    fn native_exports_assemble_exactly_and_reject_incomplete_or_forged_inventory() {
        let first = registered_test_owner();
        let mut second = registered_test_owner();
        second.contract.reference.id = OperationId::from("test.owner.second");
        second.route.operation = second.contract.reference.clone();
        second.route.contract_hash = second.contract.fingerprint().unwrap();
        let export = |entry: &TrustedRegistrationV1| {
            serde_json::json!({
                "schema_revision": 3,
                "entries": [{
                    "contract": entry.contract,
                    "route": entry.route,
                    "parameter_schema": {"type": "object"},
                    "owner_schema": pinned_schema(&entry.contract),
                }],
            })
        };
        let a = export(&first);
        let b = export(&second);
        let bytes = |value: &Value| serde_json::to_vec(value).unwrap();
        let expected = vec![
            first.contract.reference.clone(),
            second.contract.reference.clone(),
        ];
        let build = &first.route.build_id;
        let combined =
            assemble_v3_owner_catalog(&[bytes(&a), bytes(&b)], &expected, build).unwrap();
        assert_eq!(
            combined,
            assemble_v3_owner_catalog(&[bytes(&b), bytes(&a)], &expected, build).unwrap()
        );
        let report = audit_v3_owner_schemas(&combined, &expected).unwrap();
        assert_eq!(report.operations.len(), 2);
        assert!(report.operations.iter().all(|row| row.route_declared));
        assert!(assemble_v3_owner_catalog(&[bytes(&a)], &expected, build).is_err());
        assert!(assemble_v3_owner_catalog(&[bytes(&a), bytes(&a)], &expected, build).is_err());
        assert!(
            assemble_v3_owner_catalog(&[bytes(&a), bytes(&b)], &expected[..1], build,).is_err()
        );
        let mut wrong = b.clone();
        wrong["entries"][0]["route"]["build_id"] = json!("f".repeat(40));
        assert!(assemble_v3_owner_catalog(&[bytes(&a), bytes(&wrong)], &expected, build).is_err());
        let mut forged = b.clone();
        forged["entries"][0]["route"]["contract_hash"] = json!("f".repeat(64));
        assert!(assemble_v3_owner_catalog(&[bytes(&a), bytes(&forged)], &expected, build).is_err());
        let mut missing_schema = b.clone();
        missing_schema["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("owner_schema");
        assert!(
            assemble_v3_owner_catalog(&[bytes(&a), bytes(&missing_schema)], &expected, build)
                .is_err()
        );
        let legacy = json!({"schema_revision":2,"entries":b["entries"]});
        assert!(assemble_v3_owner_catalog(&[bytes(&a), bytes(&legacy)], &expected, build).is_err());
        let schema_only =
            standalone_schema_manifest(second.contract.clone(), pinned_schema(&second.contract));
        assert!(assemble_v3_owner_catalog(&[bytes(&a), schema_only], &expected, build).is_err());
    }

    fn protobuf_failure_schema(
        contract: &OperationContract,
        descriptor_bytes: Vec<u8>,
    ) -> PinnedOwnerOperationSchemaV3 {
        let mut owner = pinned_schema(contract).schema;
        owner.failure.format = OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet;
        owner.failure.descriptor_bytes = descriptor_bytes;
        owner.seal(contract).unwrap()
    }

    fn standalone_schema_manifest(
        contract: OperationContract,
        pinned: PinnedOwnerOperationSchemaV3,
    ) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema_revision": 3,
            "entries": [],
            "schema_entries": [{
                "contract": contract,
                "owner_schema": pinned,
                "build_id": "0123456789abcdef0123456789abcdef01234567"
            }]
        }))
        .unwrap()
    }

    #[test]
    fn protobuf_descriptors_are_decoded_at_trusted_installation_only() {
        let contract = registered_test_owner().contract;
        let invalid = protobuf_failure_schema(&contract, b"not a FileDescriptorSet".to_vec());
        // The provider-neutral protocol only pins bounded opaque bytes.
        invalid.validate(&contract).unwrap();
        assert!(
            decode_trusted_catalog(&standalone_schema_manifest(contract.clone(), invalid)).is_err()
        );

        // A nonempty wire with only an unknown field decodes to an empty
        // FileDescriptorSet. The provider-free size check alone accepts it.
        let empty = protobuf_failure_schema(&contract, vec![0x10, 0x00]);
        assert!(
            decode_trusted_catalog(&standalone_schema_manifest(contract.clone(), empty)).is_err()
        );

        let valid_set = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("owner/failure.proto".to_owned()),
                package: Some("owner.failure.v1".to_owned()),
                message_type: vec![prost_types::DescriptorProto {
                    name: Some("Failure".to_owned()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let valid = protobuf_failure_schema(&contract, valid_set.encode_to_vec());
        let installed =
            decode_trusted_catalog(&standalone_schema_manifest(contract.clone(), valid.clone()))
                .unwrap();
        installed
            .verify_caller_schema(&contract.reference, &valid)
            .unwrap();
    }

    #[test]
    fn pure_owner_schema_installs_without_fabricated_effectful_route() {
        let registration = registered_test_owner();
        let pinned = pinned_schema(&registration.contract);
        let trusted_v3 = serde_json::to_vec(&json!({
            "schema_revision": 3,
            "entries": [],
            "schema_entries": [{
                "contract": registration.contract,
                "owner_schema": pinned,
                "build_id": "0123456789abcdef0123456789abcdef01234567"
            }]
        }))
        .unwrap();
        let loaded = decode_trusted_catalog(&trusted_v3).unwrap();
        let reference = registered_test_owner().contract.reference;
        assert_eq!(loaded.routes.catalog().contracts().count(), 0);
        let discoverable: Vec<_> = loaded.schema_only_contracts().collect();
        assert_eq!(discoverable.len(), 1);
        assert_eq!(discoverable[0].reference, reference);
        let declared = loaded.operation_declaration(&reference).unwrap().unwrap();
        assert_eq!(
            declared.declaration,
            TrustedDeclarationKindV1::SchemaOnlyPure
        );
        assert_eq!(declared.runtime_proof, RuntimeProofV1::NotAssessed);
        let readiness = loaded.operation_readiness(&reference).unwrap().unwrap();
        assert_eq!(readiness.stage, OperationReadinessStageV1::Declared);
        assert!(readiness.runtime_evidence.is_none());
        assert_eq!(readiness.contract_hash, declared.contract_hash);
        assert_eq!(readiness.owner_schema_hash, declared.owner_schema_hash);
        assert_eq!(
            readiness.evidence.contract_pin,
            ReadinessEvidenceStateV1::PinnedInTrustedCatalog
        );
        assert_eq!(
            readiness.evidence.owner_dto_pin,
            ReadinessEvidenceStateV1::PinnedInTrustedCatalog
        );
        assert_eq!(
            readiness.evidence.route_pin,
            ReadinessEvidenceStateV1::NotPresent
        );
        assert_eq!(
            readiness.evidence.direct_executable,
            ReadinessEvidenceStateV1::NotAssessed
        );
        assert_eq!(
            readiness.evidence.temporal_server_history,
            ReadinessEvidenceStateV1::NotAssessed
        );
        assert_eq!(
            readiness.evidence.owner_receipt,
            ReadinessEvidenceStateV1::NotAssessed
        );
        assert_eq!(
            readiness.evidence.user_accepted,
            ReadinessEvidenceStateV1::NotAssessed
        );
        assert_eq!(
            declared.contract_hash,
            declared.contract.fingerprint().unwrap()
        );
        assert!(declared.owner_schema_hash.is_some());
        assert_eq!(
            serde_json::to_value(&declared).unwrap()["declaration"],
            "schema_only_pure"
        );
        assert_eq!(
            serde_json::to_value(&declared).unwrap()["runtime_proof"],
            "not_assessed"
        );
        assert_eq!(
            serde_json::to_value(&readiness).unwrap()["evidence"]["owner_receipt"],
            "not_assessed"
        );
        assert!(serde_json::to_value(&declared)
            .unwrap()
            .get("readiness")
            .is_none());
        let installed = loaded.owner_schema(&reference).unwrap();
        assert_eq!(
            loaded.owner_schema_build_id(&reference),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        loaded.verify_caller_schema(&reference, installed).unwrap();

        // A caller can mint an internally valid new schema, but may not
        // replace the independently installed owner descriptor.
        let mut forged = installed.schema.clone();
        forged.failure.descriptor_bytes =
            br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object"}"#
                .to_vec();
        let forged = forged
            .seal(loaded.schema_contracts.contract(&reference).unwrap())
            .unwrap();
        assert!(loaded.verify_caller_schema(&reference, &forged).is_err());
        assert!(loaded
            .verify_caller_schema(
                &OperationRef {
                    id: OperationId::from("unknown"),
                    revision: 1,
                },
                installed
            )
            .is_err());
        assert!(loaded
            .operation_declaration(&OperationRef {
                id: OperationId::from("proposed.only"),
                revision: 1,
            })
            .unwrap()
            .is_none());
    }

    #[test]
    fn schema_only_discovery_excludes_routes_and_rejects_duplicate_or_forged_pins() {
        let route = registered_test_owner();
        let mut pure = route.contract.clone();
        pure.reference.id = OperationId::from("test.owner.other_pure");
        let route_schema = pinned_schema(&route.contract);
        let pure_schema = pinned_schema(&pure);
        let manifest = json!({
            "schema_revision": 3,
            "entries": [{
                "contract": route.contract,
                "route": route.route,
                "parameter_schema": {"type":"object"},
                "owner_schema": route_schema
            }],
            "schema_entries": [{
                "contract": pure,
                "owner_schema": pure_schema,
                "build_id": "0123456789abcdef0123456789abcdef01234567"
            }]
        });
        let loaded = decode_trusted_catalog(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert_eq!(loaded.routes.catalog().contracts().count(), 1);
        let discoverable: Vec<_> = loaded.schema_only_contracts().collect();
        assert_eq!(discoverable.len(), 1);
        assert_eq!(
            discoverable[0].reference.id.as_str(),
            "test.owner.other_pure"
        );
        assert!(loaded
            .routes
            .catalog()
            .contract(&discoverable[0].reference)
            .is_none());

        let declarations = loaded.operation_declarations().unwrap();
        assert_eq!(declarations.len(), 2);
        assert_eq!(
            declarations[0].contract.reference.id.as_str(),
            "test.owner.other_pure"
        );
        assert_eq!(
            declarations[0].declaration,
            TrustedDeclarationKindV1::SchemaOnlyPure
        );
        assert_eq!(
            declarations[1].contract.reference.id.as_str(),
            "test.owner.pure"
        );
        assert_eq!(
            declarations[1].declaration,
            TrustedDeclarationKindV1::PinnedRoute
        );
        let readiness = loaded.operation_readiness_declarations().unwrap();
        assert_eq!(readiness.len(), 2);
        assert!(readiness.iter().all(|d| {
            d.stage == OperationReadinessStageV1::Declared && d.runtime_evidence.is_none()
        }));
        assert_eq!(readiness[0].operation, declarations[0].contract.reference);
        assert_eq!(readiness[1].operation, declarations[1].contract.reference);
        assert_eq!(
            readiness[0].evidence.route_pin,
            ReadinessEvidenceStateV1::NotPresent
        );
        assert_eq!(
            readiness[1].evidence.route_pin,
            ReadinessEvidenceStateV1::PinnedInTrustedCatalog
        );
        assert!(declarations
            .iter()
            .all(|d| d.runtime_proof == RuntimeProofV1::NotAssessed));
        assert!(readiness.iter().all(|d| {
            d.evidence.installed_owner_runtime == ReadinessEvidenceStateV1::NotAssessed
                && d.evidence.direct_executable == ReadinessEvidenceStateV1::NotAssessed
                && d.evidence.temporal_server_history == ReadinessEvidenceStateV1::NotAssessed
                && d.evidence.owner_receipt == ReadinessEvidenceStateV1::NotAssessed
                && d.evidence.authenticated_user_start == ReadinessEvidenceStateV1::NotAssessed
                && d.evidence.user_accepted == ReadinessEvidenceStateV1::NotAssessed
        }));
        assert!(declarations.iter().all(|d| d.owner_schema_hash.is_some()));

        let mut duplicate = manifest.clone();
        duplicate["schema_entries"][0]["contract"] = manifest["entries"][0]["contract"].clone();
        duplicate["schema_entries"][0]["owner_schema"] =
            manifest["entries"][0]["owner_schema"].clone();
        assert!(decode_trusted_catalog(&serde_json::to_vec(&duplicate).unwrap()).is_err());

        let mut forged = manifest;
        forged["schema_entries"][0]["owner_schema"]["fingerprint"] = json!("forged");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&forged).unwrap()).is_err());
    }

    #[test]
    fn v3_route_requires_owner_schema_and_ties_it_to_contract() {
        let entry = registered_test_owner();
        let pinned = pinned_schema(&entry.contract);
        let route = entry.route.clone();
        let contract = entry.contract.clone();
        let schema = json!({"type":"object"});
        let good = serde_json::to_vec(&json!({
            "schema_revision": 3,
            "entries": [{
                "contract": contract,
                "route": route,
                "parameter_schema": schema,
                "owner_schema": pinned
            }]
        }))
        .unwrap();
        let loaded = decode_trusted_catalog(&good).unwrap();
        assert_eq!(loaded.routes.catalog().contracts().count(), 1);
        assert_eq!(loaded.owner_schemas.len(), 1);

        let mut no_owner_schema: Value = serde_json::from_slice(&good).unwrap();
        no_owner_schema["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("owner_schema");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&no_owner_schema).unwrap()).is_err());

        let mut forged = no_owner_schema;
        forged["entries"][0]["owner_schema"] = json!(pinned_schema(&entry.contract));
        forged["entries"][0]["owner_schema"]["schema"]["owner"] = json!("caller-not-owner");
        assert!(decode_trusted_catalog(&serde_json::to_vec(&forged).unwrap()).is_err());

        let mut malformed_protobuf: Value = serde_json::from_slice(&good).unwrap();
        malformed_protobuf["entries"][0]["owner_schema"] = json!(protobuf_failure_schema(
            &entry.contract,
            b"invalid FileDescriptorSet".to_vec()
        ));
        assert!(decode_trusted_catalog(&serde_json::to_vec(&malformed_protobuf).unwrap()).is_err());
    }

    #[test]
    fn legacy_catalogs_cannot_claim_owner_schemas_and_v3_rejects_invalid_builds() {
        let registration = registered_test_owner();
        let pinned = pinned_schema(&registration.contract);
        for version in [1, 2] {
            let mut historical: Value = serde_json::from_slice(&manifest(
                version,
                (version == 2).then(|| json!({"type":"object"})),
            ))
            .unwrap();
            historical["entries"][0]["owner_schema"] = json!(pinned);
            assert!(decode_trusted_catalog(&serde_json::to_vec(&historical).unwrap()).is_err());
        }
        let invalid = serde_json::to_vec(&json!({
            "schema_revision": 3,
            "entries": [],
            "schema_entries": [{
                "contract": registration.contract,
                "owner_schema": pinned,
                "build_id": "caller-selected"
            }]
        }))
        .unwrap();
        assert!(decode_trusted_catalog(&invalid).is_err());
    }

    #[test]
    fn historical_v1_routes_remain_usable_but_have_no_unverified_schema() {
        let loaded = decode_trusted_catalog(&manifest(1, None)).unwrap();
        assert_eq!(loaded.routes.catalog().contracts().count(), 1);
        assert!(loaded.parameter_schemas.is_empty());
        let declaration = loaded.operation_declarations().unwrap().remove(0);
        assert_eq!(
            declaration.declaration,
            TrustedDeclarationKindV1::PinnedRoute
        );
        assert_eq!(declaration.runtime_proof, RuntimeProofV1::NotAssessed);
        assert!(declaration.owner_schema_hash.is_none());
        assert!(declaration.owner_schema_build_id.is_none());
        assert!(decode_trusted_catalog(&manifest(1, Some(json!({"type":"object"})))).is_err());
    }

    #[test]
    fn v2_owner_schema_is_required_typed_and_pinned_to_registered_route() {
        let schema = json!({"type":"object","properties":{"top_k":{"type":"integer"}}});
        let loaded = decode_trusted_catalog(&manifest(2, Some(schema.clone()))).unwrap();
        let operation = registered_test_owner().contract.reference;
        assert_eq!(loaded.parameter_schemas[&operation], schema);
        assert_eq!(loaded.routes.catalog().contracts().count(), 1);
        assert!(decode_trusted_catalog(&manifest(2, None)).is_err());
        assert!(decode_trusted_catalog(&manifest(2, Some(json!({"type":"string"})))).is_err());
        assert!(decode_trusted_catalog(&manifest(3, Some(schema))).is_err());
    }

    #[test]
    fn duplicate_or_forged_owner_registration_cannot_appear_in_catalog() {
        let entry = registered_test_owner();
        let payload = json!({"contract":entry.contract,"route":entry.route,"parameter_schema":{"type":"object"}});
        let duplicates = serde_json::to_vec(
            &json!({"schema_revision":2,"entries":[payload.clone(),payload.clone()]}),
        )
        .unwrap();
        assert!(decode_trusted_catalog(&duplicates).is_err());
        let mut forged = payload;
        forged["route"]["contract_hash"] = json!("false-fingerprint");
        let forged = serde_json::to_vec(&json!({"schema_revision":2,"entries":[forged]})).unwrap();
        assert!(decode_trusted_catalog(&forged).is_err());
    }

    #[test]
    fn untrusted_catalog_path_is_never_executable_authority() {
        assert!(load_trusted_owner_catalog(Path::new("./route-catalog.json")).is_err());
        assert!(load_trusted_owner_catalog(Path::new("/tmp/route-catalog.json")).is_err());
        assert!(load_trusted_owner_catalog(Path::new("/etc/alegria")).is_err());
        #[cfg(unix)]
        {
            let traversal =
                validate_config_file_trust(Path::new("/etc/alegria/../bad.json")).unwrap_err();
            assert!(traversal.to_string().contains("parent traversal"));
        }
    }

    #[test]
    fn only_fixed_native_owner_type_and_independent_queue_can_be_registered() {
        register_trusted_entry(&mut TrustedRouteCatalog::default(), registered_test_owner())
            .unwrap();

        let mut arbitrary_type = registered_test_owner();
        arbitrary_type.route.workflow_type = "CallerSelectedWorkflow".to_string();
        assert!(
            register_trusted_entry(&mut TrustedRouteCatalog::default(), arbitrary_type).is_err()
        );

        let mut parent_queue = registered_test_owner();
        parent_queue.route.task_queue = OPERATION_DAG_PARENT_QUEUE.to_string();
        assert!(register_trusted_entry(&mut TrustedRouteCatalog::default(), parent_queue).is_err());

        let mut ephemeral_build = registered_test_owner();
        ephemeral_build.route.build_id = "development".to_string();
        assert!(
            register_trusted_entry(&mut TrustedRouteCatalog::default(), ephemeral_build).is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn file_and_directory_permission_checks_reject_symlinks_and_writable_trust_roots() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "alegria-owner-catalog-permissions-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let uid = std::fs::symlink_metadata(&dir).unwrap().uid();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        verify_immutable_directory(&dir, uid).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(verify_immutable_directory(&dir, uid).is_err());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        let file = dir.join("trusted.json");
        std::fs::write(&file, b"{}").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        verify_immutable_file(&file, uid).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(verify_immutable_file(&file, uid).is_err());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

        let link = dir.join("redirect.json");
        symlink(&file, &link).unwrap();
        assert!(verify_immutable_file(&link, uid).is_err());
        std::fs::remove_file(&link).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
