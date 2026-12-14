//! The policy context must be supplied externally. Only assertions can be
//! deferred to a verified producer in the same graph.
use super::{
    decode_unique_input, encode_output, Dispatch, Ports, Registration, TruthPureWireError,
    TruthResult,
};
use crate::operations::{
    AdjudicateFactsPortsV1, AdjudicateFactsV1 as Adjudicate, PureTruthOperation,
};
use operation_protocol::{
    owner_schema_json::{infallible_named_owner_schema, InputField},
    Operation, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3, PortId, TypedPort,
};
use serde::de::DeserializeOwned;

pub(super) fn registration() -> Registration {
    Registration {
        contract: Adjudicate::contract(),
        schema,
        dispatch: Dispatch::Named {
            validate,
            execute,
            supports_produced: |port| port.as_str() == Adjudicate::ASSERTIONS.name,
        },
    }
}

fn schema() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
    infallible_named_owner_schema::<Adjudicate>(
        [
            InputField::<Adjudicate>::new(Adjudicate::ASSERTIONS.name, |i| &i.assertions),
            InputField::<Adjudicate>::new(Adjudicate::CONTEXT.name, |i| &i.context),
        ],
        "truth.infallible_failure",
        1,
    )
}

fn decode<T: DeserializeOwned>(_: TypedPort<T>, bytes: &[u8]) -> TruthResult<T> {
    decode_unique_input(bytes)
}

fn validate(port: &PortId, bytes: &[u8]) -> TruthResult<()> {
    match port.as_str() {
        name if name == Adjudicate::ASSERTIONS.name => {
            decode(Adjudicate::ASSERTIONS, bytes).map(drop)
        }
        name if name == Adjudicate::CONTEXT.name => decode(Adjudicate::CONTEXT, bytes).map(drop),
        _ => Err(TruthPureWireError::InvalidInput),
    }
}

fn required<T: DeserializeOwned>(inputs: &Ports<'_>, port: TypedPort<T>) -> TruthResult<T> {
    let payload = inputs
        .get(&PortId::from(port.name))
        .ok_or(TruthPureWireError::InvalidInput)?;
    decode(port, payload)
}

fn execute(inputs: &Ports<'_>) -> TruthResult<Vec<u8>> {
    let input = AdjudicateFactsPortsV1 {
        assertions: required(inputs, Adjudicate::ASSERTIONS)?,
        context: required(inputs, Adjudicate::CONTEXT)?,
    };
    encode_output(&Adjudicate::evaluate(&input))
}
