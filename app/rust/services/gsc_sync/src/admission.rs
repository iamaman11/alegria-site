//! Pure owner-local ValidateOnly and effect invocation shape checks.
//! These checks are deliberately not authorization. The native Activity
//! must independently attest History and commit the SQL send permit.
use google_contracts::wire::{CredentialClass, GoogleCommand, GoogleOperation, PreparedGoogleCall};
use google_contracts::GoogleFailureV1 as Failure;
use operation_protocol::{
    OperationRef, OwnerInvocationV1, OwnerValidationRequestV1, OwnerValidationResultV1,
};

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

/// One checked input and its derived provider request. The transport takes this
/// pair together so the bytes attributed to a response cannot diverge from the call.
pub struct PreparedInvocation<'a> {
    operation: &'a OperationRef,
    source: &'a [u8],
    command: GoogleCommand,
    call: PreparedGoogleCall,
}

impl<'a> PreparedInvocation<'a> {
    pub(crate) fn new(binding: &'a GoogleOperation, source: &'a [u8]) -> Result<Self, Failure> {
        let command = binding.decode(source)?;
        let call = command.prepare()?;
        Ok(Self {
            operation: &binding.contract().reference,
            source,
            command,
            call,
        })
    }

    pub fn source(&self) -> &'a [u8] {
        self.source
    }

    pub fn command(&self) -> &GoogleCommand {
        &self.command
    }

    pub fn credential_class(&self) -> CredentialClass {
        self.call.credential_class()
    }

    pub(crate) fn transport_parts(&self) -> (&OperationRef, &[u8], &PreparedGoogleCall) {
        (self.operation, self.source, &self.call)
    }
}

pub fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<PreparedInvocation<'_>, Failure> {
    let operation = &invocation.checked_dispatch.operation;
    let binding = GoogleOperation::lookup(operation)?;
    let source = invocation
        .single_external_payload(binding.contract(), b"{}")
        .map_err(|_| Failure::InvalidInput)?;
    PreparedInvocation::new(binding, source)
}
