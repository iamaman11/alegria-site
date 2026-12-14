//! Pure owner-local ValidateOnly and effect invocation shape checks.
//! These checks are deliberately not authorization. The native Activity
//! must independently attest History and commit the SQL send permit.
use google_contracts::wire::{GoogleCommand, GoogleOperation};
use google_contracts::GoogleFailureV1 as Failure;
use operation_protocol::{OwnerInvocationV1, OwnerValidationRequestV1, OwnerValidationResultV1};

pub fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, Failure> {
    let binding = GoogleOperation::lookup(&request.operation)?;
    let input = request
        .single_external_payload(binding.contract(), b"{}")
        .map_err(|_| Failure::InvalidInput)?;
    binding.decode(input)?.prepare()?;
    OwnerValidationResultV1::accepted(request).map_err(|_| Failure::InvalidInput)
}

pub fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], GoogleCommand), Failure> {
    let binding = GoogleOperation::lookup(&invocation.checked_dispatch.operation)?;
    let source = invocation
        .single_external_payload(binding.contract(), b"{}")
        .map_err(|_| Failure::InvalidInput)?;
    let command = binding.decode(source)?;
    command.prepare()?;
    Ok((source, command))
}
