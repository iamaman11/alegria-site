//! Authoring binds the same typed ports to the contract, schema and codec.
use super::{
    decode_cms_port, descriptor, named_ports, serialize_output, Dispatch, Ports, Registration,
    Schema, SeoStepsPureWireError as WireError, WireRole,
};
use crate::site_plan_author::{
    AuthorError, AuthorPlanFailureV1, AuthorSitePlan as Author, AuthorSitePlanInputV1, EditLocation,
};
use crate::site_reconcile_operation::SiteChangesV1;
use operation_protocol::{
    owner_failure_diagnostic::OwnerFailureDiagnosticV1, ArtifactSchema, Operation,
    OwnerDtoDescriptorV3, OwnerOperationSchemaV3, OwnerSchemaErrorV3, PortId, TypedPort,
    DAG_MAX_INPUT_BYTES, OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use std::collections::BTreeMap;

pub(super) fn registration() -> Registration {
    named_ports::<Author>(
        schema,
        Dispatch::Deferred {
            validate: |ports, _| validate_site_author_ports(ports),
            execute: |_, ports, _| Ok((Author::CHANGES.name, execute_site_author_ports(ports)?)),
        },
    )
}

fn describe<T: schemars::JsonSchema>(
    port: TypedPort<T>,
    role: WireRole,
) -> Result<(PortId, OwnerDtoDescriptorV3), OwnerSchemaErrorV3> {
    let (id, artifact) = port.declaration();
    Ok((id, descriptor::<T>(&artifact, role)?))
}

fn schema() -> Schema {
    let contract = Author::contract();
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([
            describe(Author::CURRENT, WireRole::DeserializeInput)?,
            describe(Author::EDITS, WireRole::DeserializeInput)?,
        ]),
        outputs: BTreeMap::from([describe(Author::CHANGES, WireRole::SerializeOutput)?]),
        failure: descriptor::<<Author as Operation>::Failure>(
            &ArtifactSchema {
                id: "planning.site_plan.author_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )?,
    }
    .seal(&contract)
}

fn available<T: serde::de::DeserializeOwned>(
    ports: &Ports,
    port: TypedPort<T>,
) -> Result<Option<T>, WireError> {
    ports
        .get(&PortId::from(port.name))
        .map(|bytes| decode_cms_port(bytes).map_err(|_| WireError::InvalidInput))
        .transpose()
}

fn encode<T: serde::Serialize>(_: TypedPort<T>, value: &T) -> Result<Vec<u8>, WireError> {
    serialize_output(value)
}

enum Inputs {
    Deferred,
    Complete(AuthorSitePlanInputV1),
}

fn decode(ports: &Ports) -> Result<Inputs, WireError> {
    if ports
        .keys()
        .any(|id| id.as_str() != Author::CURRENT.name && id.as_str() != Author::EDITS.name)
    {
        return Err(WireError::InvalidInput);
    }
    let bytes = ports
        .values()
        .try_fold(0usize, |total, input| total.checked_add(input.len()));
    if bytes.is_none_or(|total| total > DAG_MAX_INPUT_BYTES) {
        return Err(WireError::InputTooLarge);
    }
    let current = available(ports, Author::CURRENT)?;
    let edits = available(ports, Author::EDITS)?;
    match (current, edits) {
        (Some(current), Some(edits)) => {
            Ok(Inputs::Complete(AuthorSitePlanInputV1 { current, edits }))
        }
        (None, Some(edits)) => {
            edits.validate_located().map_err(author_failure)?;
            Ok(Inputs::Deferred)
        }
        (_, None) => Ok(Inputs::Deferred),
    }
}

fn evaluate(input: &AuthorSitePlanInputV1) -> Result<(SiteChangesV1, Vec<u8>), WireError> {
    let result = Author::evaluate_located(input).map_err(author_failure)?;
    let bytes = encode(Author::CHANGES, &result)?;
    Ok((result, bytes))
}

/// Only the owner request envelope can establish that missing ports are Produced.
pub fn validate_site_author_ports(ports: &Ports) -> Result<(), WireError> {
    match decode(ports)? {
        Inputs::Deferred => Ok(()),
        Inputs::Complete(input) => evaluate(&input).map(drop),
    }
}

pub fn execute_site_author_ports(ports: &Ports) -> Result<Vec<u8>, WireError> {
    execute(ports).map(|(_, bytes)| bytes)
}

fn execute(ports: &Ports) -> Result<(SiteChangesV1, Vec<u8>), WireError> {
    match decode(ports)? {
        Inputs::Deferred => Err(WireError::InvalidInput),
        Inputs::Complete(input) => evaluate(&input),
    }
}

/// Offline preview follows the same strict codec, domain checks and result budget
/// as the owner. The supplied snapshot is local and carries no write authority.
pub fn preview_site_plan_changes(
    current: Vec<u8>,
    edits: Vec<u8>,
) -> Result<SiteChangesV1, WireError> {
    let ports = BTreeMap::from([
        (Author::CURRENT.name.into(), current),
        (Author::EDITS.name.into(), edits),
    ]);
    execute(&ports).map(|(changes, _)| changes)
}

fn author_failure(error: AuthorError) -> WireError {
    let Ok(failure_json) = serde_json::to_vec(&error.failure) else {
        return WireError::InvalidOutput;
    };
    WireError::DiagnosedFailure {
        operation: Author::contract().reference,
        failure_json,
        diagnostic: diagnostic(&error),
    }
}

fn diagnostic(error: &AuthorError) -> OwnerFailureDiagnosticV1 {
    use AuthorPlanFailureV1 as F;
    let code = match (error.location, error.failure) {
        (Some(EditLocation::Link(_)), F::InvalidPath) => "planning.invalid_link_path",
        (Some(EditLocation::Link(_)), F::InvalidPage) => "planning.invalid_link_page",
        (_, F::InvalidBudget) => "planning.invalid_budget",
        (_, F::InvalidPage) => "planning.invalid_page",
        (_, F::InvalidPath) => "planning.invalid_path",
        (_, F::InvalidLink) => "planning.invalid_link",
        (_, F::DuplicateEdit) => "planning.duplicate_edit",
        (_, F::UnknownPage) => "planning.unknown_page",
        (_, F::ProtectedPage) => "planning.protected_page",
        (_, F::ProtectedLink) => "planning.protected_link",
        (_, F::EmptyPlan) => "planning.empty_plan",
        (_, F::Reconcile { .. }) => "planning.reconcile_failed",
    };
    OwnerFailureDiagnosticV1 {
        code: code.into(),
        item_index: error.location.map(|location| match location {
            EditLocation::Page(index) | EditLocation::Link(index) => index,
        }),
    }
}
