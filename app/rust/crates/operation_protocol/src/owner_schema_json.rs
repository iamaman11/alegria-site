//! Narrow JSON descriptor and typed command-envelope wire boundary.
//!
//! JSON Schema dialect and root-shape checks are a defense-in-depth ingress
//! guard. Only the owner-local generated schema + typed codec can attest that
//! every declared schema field actually describes the compiled Rust DTO.

use std::fmt;

use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;

const DRAFT_2020_12_URI: &str = "https://json-schema.org/draft/2020-12/schema";

/// `serde_json::Value` alone has last-wins map semantics on duplicate keys.
/// Reject repeated keys recursively before judging any descriptor syntax.
struct UniqueJson(Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;

        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("JSON with unique object keys")
            }

            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(value)))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(value.into())))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(value.into())))
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(
                    serde_json::Number::from_f64(value)
                        .ok_or_else(|| E::custom("invalid JSON number"))?,
                )))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value.to_owned())))
            }

            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(value)))
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                self.visit_unit()
            }

            fn visit_some<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                UniqueJson::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = sequence.next_element::<UniqueJson>()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = serde_json::Map::new();
                while let Some((key, UniqueJson(value))) = map.next_entry::<String, UniqueJson>()? {
                    if values.insert(key, value).is_some() {
                        return Err(A::Error::custom("duplicate owner descriptor JSON key"));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }

        deserializer.deserialize_any(UniqueVisitor)
    }
}

/// Decode a schema envelope without losing duplicate keys during map parsing.
pub fn decode_unique_schema_json(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let UniqueJson(value) = serde_json::from_slice(bytes)?;
    Ok(value)
}

/// Check the exact owner-declared scope in an already bounded command.
/// Only its typed RunScope.run_id may change. The caller still compiles and
/// validates the complete owner DTO, and separately authorizes execution.
pub(crate) fn bind_command_run_scope(
    payload: &mut Vec<u8>,
    path: &[String],
    tenant_id: &str,
    schedule_id: &str,
    occurrence_id: &str,
) -> Result<(), crate::InlinePureRecipeError> {
    use crate::{InlinePureRecipeError as Failure, RunScope};

    let mut value = decode_unique_schema_json(payload).map_err(|_| Failure::InvalidLiteral)?;
    let mut slot = &mut value;
    for key in path {
        slot = slot
            .as_object_mut()
            .and_then(|object| object.get_mut(key))
            .ok_or(Failure::InvalidScope)?;
    }
    let mut scope: RunScope =
        serde_json::from_value(slot.clone()).map_err(|_| Failure::InvalidScope)?;
    if scope.tenant_id != tenant_id || scope.run_id != schedule_id {
        return Err(Failure::InvalidScope);
    }
    if schedule_id != occurrence_id {
        scope.run_id = occurrence_id.to_owned();
        *slot = serde_json::to_value(scope).map_err(|_| Failure::InvalidScope)?;
        *payload = serde_json::to_vec(&value).map_err(|_| Failure::InvalidLiteral)?;
    }
    Ok(())
}

pub(crate) fn validate_json_schema_2020_12(bytes: &[u8]) -> Result<(), &'static str> {
    let schema =
        decode_unique_schema_json(bytes).map_err(|_| "invalid/ambiguous descriptor JSON")?;
    match schema {
        // The impossible payload schema is the wire shape of Infallible.
        Value::Bool(false) => Ok(()),
        Value::Object(object) => {
            if object.get("$schema").and_then(Value::as_str) != Some(DRAFT_2020_12_URI) {
                return Err("owner schema dialect must be JSON Schema 2020-12");
            }
            if ![
                "type",
                "properties",
                "items",
                "prefixItems",
                "enum",
                "const",
                "$ref",
                "oneOf",
                "anyOf",
                "allOf",
                "not",
                "if",
                "patternProperties",
            ]
            .iter()
            .any(|key| object.contains_key(*key))
            {
                return Err("schema does not constrain the root payload");
            }
            if let Some(kind) = object.get("type") {
                let valid_type = |name: &str| {
                    matches!(
                        name,
                        "null" | "boolean" | "object" | "array" | "number" | "integer" | "string"
                    )
                };
                match kind {
                    Value::String(name) if valid_type(name) => {}
                    Value::Array(names)
                        if !names.is_empty()
                            && names
                                .iter()
                                .all(|name| name.as_str().is_some_and(valid_type)) => {}
                    _ => return Err("invalid JSON Schema root type"),
                }
            }
            Ok(())
        }
        _ => Err("owner descriptor is not a structural JSON Schema"),
    }
}

/// Infer each named port's transport DTO from a field of the operation input.
/// The port name must also exist in the contract. No values are instantiated.
#[cfg(feature = "owner-schema")]
#[macro_export]
macro_rules! named_owner_schema {
    ($op:ty, $($field:ident),+ $(,)?) => {
        $crate::owner_schema_json::named_owner_schema::<$op>([
            $($crate::owner_schema_json::InputField::<$op>::new(
                stringify!($field), |input| &input.$field
            )),+
        ])
    };
}

/// Owners opt in to schema generation. Consumers only need the wire validator.
#[cfg(feature = "owner-schema")]
pub use generation::{
    descriptor, infallible_named_owner_schema, infallible_owner_schema, named_owner_schema,
    owner_schema, owner_schema_with_outputs, typed_owner_schema, InputField, OutputField, WireRole,
};

#[cfg(feature = "owner-schema")]
mod generation {
    use crate::{
        ArtifactSchema, Operation, OperationContract, OwnerDtoDescriptorFormatV3,
        OwnerDtoDescriptorV3, OwnerFailureSchema, OwnerOperationSchemaV3, OwnerSchemaErrorV3,
        PinnedOwnerOperationSchemaV3, PlanError, PortDirection, PortId, PortIssue,
        OWNER_SCHEMA_ATTESTATION_REVISION_V3,
    };
    use schemars::{generate::SchemaSettings, JsonSchema};
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, Copy)]
    pub enum WireRole {
        DeserializeInput,
        SerializeOutput,
        SerializeFailure,
    }

    /// Generate a directional schema for a single Rust transport type.
    pub fn descriptor<T: JsonSchema>(
        artifact: &ArtifactSchema,
        role: WireRole,
    ) -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3> {
        let settings = SchemaSettings::draft2020_12();
        let generator = match role {
            WireRole::DeserializeInput => settings.for_deserialize(),
            WireRole::SerializeOutput | WireRole::SerializeFailure => settings.for_serialize(),
        };
        let schema = generator.into_generator().into_root_schema_for::<T>();
        let descriptor_bytes = serde_json::to_vec(&schema).map_err(|error| {
            OwnerSchemaErrorV3::InvalidV2Contract(PlanError::Serialization(error.to_string()))
        })?;
        Ok(OwnerDtoDescriptorV3 {
            schema_id: artifact.id.clone(),
            revision: artifact.revision,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes,
        })
    }

    struct FieldDescriptor {
        port: PortId,
        describe: fn(&ArtifactSchema) -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3>,
    }

    /// The accessor ties the descriptor to a deserialized field of the operation input.
    pub struct InputField<O: Operation>(FieldDescriptor, std::marker::PhantomData<fn() -> O>);

    impl<O: Operation> InputField<O> {
        pub fn new<T: JsonSchema + serde::de::DeserializeOwned>(
            name: &'static str,
            _: fn(&O::Input) -> &T,
        ) -> Self {
            Self(
                FieldDescriptor {
                    port: name.into(),
                    describe: |artifact| descriptor::<T>(artifact, WireRole::DeserializeInput),
                },
                std::marker::PhantomData,
            )
        }
    }

    /// The accessor ties the descriptor to a serialized field of the operation output.
    pub struct OutputField<O: Operation>(FieldDescriptor, std::marker::PhantomData<fn() -> O>);

    impl<O: Operation> OutputField<O> {
        pub fn new<T: JsonSchema + serde::Serialize>(
            name: &'static str,
            _: fn(&O::Output) -> &T,
        ) -> Self {
            Self(
                FieldDescriptor {
                    port: name.into(),
                    describe: |artifact| descriptor::<T>(artifact, WireRole::SerializeOutput),
                },
                std::marker::PhantomData,
            )
        }
    }

    impl<T: JsonSchema> crate::TypedPort<T> {
        /// Derive the schema from the same DTO and artifact as the contract port.
        pub fn descriptor(
            &self,
            role: WireRole,
        ) -> Result<(PortId, OwnerDtoDescriptorV3), OwnerSchemaErrorV3> {
            let (id, artifact) = self.declaration();
            Ok((id, descriptor::<T>(&artifact, role)?))
        }
    }

    fn failure_descriptor<O: Operation>() -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3>
    where
        O::Failure: JsonSchema + OwnerFailureSchema,
    {
        descriptor::<O::Failure>(
            &ArtifactSchema {
                id: O::Failure::SCHEMA_ID.into(),
                revision: O::Failure::SCHEMA_REVISION,
            },
            WireRole::SerializeFailure,
        )
    }

    /// The operation supplies all three DTOs. No port names or schema IDs at registration.
    pub fn typed_owner_schema<O: Operation>(
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Input: JsonSchema,
        O::Output: JsonSchema,
        O::Failure: JsonSchema + OwnerFailureSchema,
    {
        owner_schema::<O>(failure_descriptor::<O>()?)
    }

    pub fn named_owner_schema<O: Operation>(
        inputs: impl IntoIterator<Item = InputField<O>>,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
        O::Failure: JsonSchema + OwnerFailureSchema,
    {
        named::<O>(inputs, failure_descriptor::<O>()?)
    }

    pub fn infallible_named_owner_schema<O: Operation<Failure = std::convert::Infallible>>(
        inputs: impl IntoIterator<Item = InputField<O>>,
        id: &str,
        revision: u32,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
    {
        named::<O>(inputs, infallible(id, revision))
    }

    fn infallible(id: &str, revision: u32) -> OwnerDtoDescriptorV3 {
        OwnerDtoDescriptorV3 {
            schema_id: id.into(),
            revision,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: b"false".to_vec(),
        }
    }

    pub fn infallible_owner_schema<O: Operation<Failure = std::convert::Infallible>>(
        id: &str,
        revision: u32,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Input: JsonSchema,
        O::Output: JsonSchema,
    {
        owner_schema::<O>(infallible(id, revision))
    }

    /// Named inputs may have different DTOs. Reject duplicates before map insertion
    /// can erase an earlier declaration.
    fn named<O: Operation>(
        inputs: impl IntoIterator<Item = InputField<O>>,
        failure: OwnerDtoDescriptorV3,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
    {
        let contract = O::contract();
        let ports = describe_fields(
            &contract,
            PortDirection::Input,
            inputs.into_iter().map(|field| field.0),
        )?;
        seal_single_output::<O>(&contract, ports, failure)
    }

    fn describe_fields(
        contract: &OperationContract,
        direction: PortDirection,
        fields: impl IntoIterator<Item = FieldDescriptor>,
    ) -> Result<BTreeMap<PortId, OwnerDtoDescriptorV3>, OwnerSchemaErrorV3> {
        let expected = match direction {
            PortDirection::Input => &contract.inputs,
            PortDirection::Output => &contract.outputs,
        };
        let mut ports = BTreeMap::new();
        for FieldDescriptor { port, describe } in fields {
            let artifact = expected
                .get(&port)
                .ok_or_else(|| OwnerSchemaErrorV3::Port {
                    operation: contract.reference.clone(),
                    direction,
                    port: port.clone(),
                    issue: PortIssue::Unexpected,
                })?;
            let dto = describe(artifact)?;
            if ports.insert(port.clone(), dto).is_some() {
                return Err(OwnerSchemaErrorV3::Port {
                    operation: contract.reference.clone(),
                    direction,
                    port,
                    issue: PortIssue::Duplicate,
                });
            }
        }
        Ok(ports)
    }

    /// Seal one input DTO and a typed field for every named output port.
    pub fn owner_schema_with_outputs<O: Operation>(
        outputs: impl IntoIterator<Item = OutputField<O>>,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Input: JsonSchema,
        O::Failure: JsonSchema + OwnerFailureSchema,
    {
        let contract = O::contract();
        let inputs = single_input::<O>(&contract)?;
        let outputs = describe_fields(
            &contract,
            PortDirection::Output,
            outputs.into_iter().map(|field| field.0),
        )?;
        seal(&contract, inputs, outputs, failure_descriptor::<O>()?)
    }

    fn single_port(
        contract: &OperationContract,
        direction: PortDirection,
    ) -> Result<(&PortId, &ArtifactSchema), OwnerSchemaErrorV3> {
        let ports = match direction {
            PortDirection::Input => &contract.inputs,
            PortDirection::Output => &contract.outputs,
        };
        ports
            .first_key_value()
            .filter(|_| ports.len() == 1)
            .ok_or_else(|| OwnerSchemaErrorV3::PortCount {
                operation: contract.reference.clone(),
                direction,
                actual: ports.len(),
            })
    }

    /// Seal the single input and output ports against the actual owner contract.
    pub fn owner_schema<O>(
        failure: OwnerDtoDescriptorV3,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O: Operation,
        O::Input: JsonSchema,
        O::Output: JsonSchema,
    {
        let contract = O::contract();
        seal_single_output::<O>(&contract, single_input::<O>(&contract)?, failure)
    }

    fn single_input<O: Operation>(
        contract: &OperationContract,
    ) -> Result<BTreeMap<PortId, OwnerDtoDescriptorV3>, OwnerSchemaErrorV3>
    where
        O::Input: JsonSchema,
    {
        let (port, schema) = single_port(contract, PortDirection::Input)?;
        Ok(BTreeMap::from([(
            port.clone(),
            descriptor::<O::Input>(schema, WireRole::DeserializeInput)?,
        )]))
    }

    fn seal_single_output<O: Operation>(
        contract: &OperationContract,
        inputs: BTreeMap<PortId, OwnerDtoDescriptorV3>,
        failure: OwnerDtoDescriptorV3,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
    {
        let (port, schema) = single_port(contract, PortDirection::Output)?;
        let outputs = BTreeMap::from([(
            port.clone(),
            descriptor::<O::Output>(schema, WireRole::SerializeOutput)?,
        )]);
        seal(contract, inputs, outputs, failure)
    }

    fn seal(
        contract: &OperationContract,
        inputs: BTreeMap<PortId, OwnerDtoDescriptorV3>,
        outputs: BTreeMap<PortId, OwnerDtoDescriptorV3>,
        failure: OwnerDtoDescriptorV3,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3> {
        OwnerOperationSchemaV3 {
            schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            v2_contract_fingerprint: contract.fingerprint()?,
            inputs,
            outputs,
            failure,
        }
        .seal(contract)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_ingress_rejects_unknown_dialect_and_nested_duplicates() {
        let valid = br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"a":{"type":"string"}}}"#;
        assert!(validate_json_schema_2020_12(valid).is_ok());
        assert!(validate_json_schema_2020_12(b"false").is_ok());
        assert!(validate_json_schema_2020_12(b"true").is_err());
        assert!(validate_json_schema_2020_12(br#"{"type":"object"}"#).is_err());
        let nested_duplicate = br#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"a":{"type":"string","type":"integer"}}}"#;
        assert!(validate_json_schema_2020_12(nested_duplicate).is_err());
    }
}
