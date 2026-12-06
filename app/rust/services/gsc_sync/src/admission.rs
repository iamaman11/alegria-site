//! Pure owner-local ValidateOnly and effect invocation shape checks.
//! These checks are deliberately not authorization. The native Activity
//! must independently attest History and commit the SQL send permit.
use google_contracts::wire::GoogleCommand;
use google_contracts::GoogleFailureV1 as Failure;
use operation_protocol::{
    ArtifactBinding, OwnerInvocationV1, OwnerValidationRequestV1, OwnerValidationResultV1, PortId,
};

pub fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, Failure> {
    request
        .validate_shape()
        .map_err(|_| Failure::InvalidInput)?;
    let input = request
        .external_inputs
        .get(&PortId::from("input"))
        .ok_or(Failure::InvalidInput)?;
    let command = GoogleCommand::decode(&request.operation, &input.payload)?;
    let contract = command.contract();
    if request.owner != contract.owner
        || request.contract_hash != contract.fingerprint().map_err(|_| Failure::InvalidInput)?
        || request.input_schemas != contract.inputs
        || request.command_bytes != b"{}"
        || !request.produced_input_ports.is_empty()
        || request.external_inputs.len() != 1
    {
        return Err(Failure::InvalidInput);
    }
    command.prepare()?;
    OwnerValidationResultV1::accepted(request).map_err(|_| Failure::InvalidInput)
}

pub fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], GoogleCommand), Failure> {
    let checked = &invocation.checked_dispatch;
    let port = PortId::from("input");
    let bound = invocation
        .bound_inputs
        .get(&port)
        .ok_or(Failure::InvalidInput)?;
    let source = bound.artifact.payload.as_slice();
    let command = GoogleCommand::decode(&checked.operation, source)?;
    let contract = command.contract();
    if checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != 1
        || !matches!(&bound.source, ArtifactBinding::External { artifact } if artifact == &bound.artifact_id)
        || bound.produced_evidence.is_some()
        || bound.artifact.scope != checked.scope
        || bound.artifact.schema != contract.inputs[&port]
    {
        return Err(Failure::InvalidInput);
    }
    command.prepare()?;
    Ok((source, command))
}
