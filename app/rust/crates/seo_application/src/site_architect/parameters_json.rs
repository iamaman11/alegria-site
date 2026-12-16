//! Trusted JSON authoring wire adapter for the existing siteArchitect operation catalog.
//!
//! A recipe supplies JSON values, never Rust type names or Task Queues. An
//! installed owner binds those values to its concrete serde DTO or registers
//! an explicit remote ValidateOnly requirement. The generic DAG remains
//! unaware of provider DTOs and never grants execution admission here.

use std::collections::BTreeMap;

use operation_protocol::{
    owner_content_hash, ArtifactTypeId, ContractCatalog, ContractHash, Operation, OperationRef,
    OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3, OwnerSchemaErrorV3,
    PinnedOwnerOperationSchemaV3, PlanError, PortId,
};
use seo_domain::extraction::operations::{
    CanonicalizeMentions, EditorialTopics, EntitySpans, LayerRoute, OperationalEntities,
};
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::typed_json::{normalized_wire_json_value, preserves_authored_fields, UniqueJsonValue};

type DecodeParameters = Box<dyn Fn(&Value) -> Result<Vec<u8>, String> + Send + Sync>;

struct ParameterDescriptor {
    contract_hash: ContractHash,
    schema: Value,
    schema_hash: String,
    local_decoder: Option<DecodeParameters>,
}

/// A V3 owner schema is installed by a trusted owner catalog, independently
/// from provider parameters and all runtime Start/receipt authorities.
struct OwnerSchemaDescriptor {
    pinned: PinnedOwnerOperationSchemaV3,
    build_id: Option<String>,
    route_declared: bool,
}

/// Small enough for the complete MCP tool list. Raw DTO descriptor bytes and
/// JSON Schema trees belong only to an individually requested inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct OwnerSchemaSummaryV1 {
    pub schema_revision: u16,
    pub schema_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    pub route_declared: bool,
    pub input_ports: usize,
    pub output_ports: usize,
    pub verification: &'static str,
}

/// Safe DTO discovery: JSON Schema is its complete validated JSON value,
/// including the valid `false` root. Protobuf FileDescriptorSet bytes are
/// never serialized to MCP/CLI: only their identity and digest are shown.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct OwnerDtoDescriptionV1 {
    pub schema_id: ArtifactTypeId,
    pub revision: u32,
    pub format: &'static str,
    pub descriptor_blake3: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct OwnerSchemaDescriptionV1 {
    pub summary: OwnerSchemaSummaryV1,
    pub inputs: BTreeMap<PortId, OwnerDtoDescriptionV1>,
    pub outputs: BTreeMap<PortId, OwnerDtoDescriptionV1>,
    pub failure: OwnerDtoDescriptionV1,
}

/// Authoring-only JSON envelope. The graph planner never decodes provider
/// settings: the installed owner codec is the sole DTO validation boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct RecipeParameters(
    #[cfg_attr(feature = "mcp-schema", schemars(with = "BTreeMap<String, Value>"))] Value,
);

impl<'de> Deserialize<'de> for RecipeParameters {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        UniqueJsonValue::deserialize(deserializer).map(|value| Self(value.0))
    }
}

impl Default for RecipeParameters {
    fn default() -> Self {
        Self(json!({}))
    }
}

impl RecipeParameters {
    pub fn is_empty(&self) -> bool {
        self.0.as_object().is_some_and(|map| map.is_empty())
    }
}

impl From<Value> for RecipeParameters {
    fn from(value: Value) -> Self {
        Self(value)
    }
}

/// One logical trusted operation catalog, with optional owner-owned parameter
/// contracts. Registering an operation schema does NOT register an executable
/// owner route or prove that provider credentials are available.
pub struct SiteArchitectCatalog {
    contracts: ContractCatalog,
    parameters: BTreeMap<OperationRef, ParameterDescriptor>,
    owner_schemas: BTreeMap<OperationRef, OwnerSchemaDescriptor>,
}

#[derive(Debug, Error)]
pub enum ParameterError {
    #[error("parameter contract references an unregistered operation")]
    UnknownOperation,
    #[error("parameter contract fingerprint differs from its installed operation")]
    MismatchedContract,
    #[error("parameter contract already registered for this operation")]
    Duplicate,
    #[error("parameter schema must describe an object")]
    InvalidSchema,
    #[error("registered parameter schema is unavailable for this operation")]
    MissingSchema,
    #[error("parameters cannot be decoded into the installed owner's Rust DTO")]
    InvalidParameters,
    #[error("parameter JSON cannot be encoded")]
    Encoding,
    #[error("owner structural schema is already installed for this operation")]
    DuplicateOwnerSchema,
    #[error("owner schema build identity is not an immutable source SHA")]
    InvalidOwnerBuildId,
    #[error("owner structural schema is invalid or differs from the installed operation")]
    InvalidOwnerSchema(#[from] OwnerSchemaErrorV3),
    #[error("registered operation contract is invalid")]
    InvalidContract(#[from] PlanError),
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct ParameterDescription {
    pub json_schema: Value,
    pub schema_hash: String,
    pub verification: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckedParameters {
    pub digest: String,
    /// Only a codec compiled from the owner's Rust DTO may assert this.
    pub verification: &'static str,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoParameters {}

impl SiteArchitectCatalog {
    pub fn new(contracts: ContractCatalog) -> Self {
        Self {
            contracts,
            parameters: BTreeMap::new(),
            owner_schemas: BTreeMap::new(),
        }
    }

    pub fn catalog(&self) -> &ContractCatalog {
        &self.contracts
    }

    pub fn register_contract(
        &mut self,
        contract: operation_protocol::OperationContract,
    ) -> Result<(), ParameterError> {
        self.contracts.register_contract(contract)?;
        Ok(())
    }

    /// Call only for a trusted installed owner, never from user-authored JSON.
    /// The schema is discoverable; the concrete serde DTO validates values.
    pub fn register_local<T>(
        &mut self,
        operation: &OperationRef,
        contract_hash: &ContractHash,
        schema: Value,
    ) -> Result<(), ParameterError>
    where
        T: DeserializeOwned + Serialize + Send + Sync + 'static,
    {
        let descriptor = self.descriptor(operation, contract_hash, schema)?;
        self.parameters.insert(
            operation.clone(),
            ParameterDescriptor {
                local_decoder: Some(Box::new(|value: &Value| {
                    let decoded: T = serde_json::from_value(value.clone())
                        .map_err(|_| "invalid typed parameters".to_owned())?;
                    let normalized = normalized_wire_json_value(&decoded)
                        .map_err(|_| "parameter normalization failed".to_owned())?;
                    if !preserves_authored_fields(value, &normalized) {
                        return Err(
                            "typed parameters dropped or changed authored settings".to_owned()
                        );
                    }
                    serde_json::to_vec(&decoded).map_err(|_| "parameter encoding failed".to_owned())
                })),
                ..descriptor
            },
        );
        Ok(())
    }

    /// A separately deployed owner may publish a trusted schema without
    /// linking its Rust DTO into this application. Its bytes still require a
    /// real owner ValidateOnly Child result before any effect can start.
    pub fn register_remote(
        &mut self,
        operation: &OperationRef,
        contract_hash: &ContractHash,
        schema: Value,
    ) -> Result<(), ParameterError> {
        let descriptor = self.descriptor(operation, contract_hash, schema)?;
        self.parameters.insert(operation.clone(), descriptor);
        Ok(())
    }

    /// Only a separately installed, owner-issued V3 pin may call this
    /// registration path. A locally parsed or model-authored pin is not an
    /// attestation, and even a valid pin never enables Start or provider use.
    pub fn register_owner_schema(
        &mut self,
        operation: &OperationRef,
        schema: &PinnedOwnerOperationSchemaV3,
        build_id: Option<&str>,
        route_declared: bool,
    ) -> Result<(), ParameterError> {
        let contract = self
            .contracts
            .contract(operation)
            .ok_or(ParameterError::UnknownOperation)?;
        if self.owner_schemas.contains_key(operation) {
            return Err(ParameterError::DuplicateOwnerSchema);
        }
        schema.validate(contract)?;
        if let Some(build) = build_id {
            if build.len() != 40
                || !build.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !build.bytes().any(|byte| byte != b'0')
            {
                return Err(ParameterError::InvalidOwnerBuildId);
            }
        }
        self.owner_schemas.insert(
            operation.clone(),
            OwnerSchemaDescriptor {
                pinned: schema.clone(),
                build_id: build_id.map(str::to_owned),
                route_declared,
            },
        );
        Ok(())
    }

    pub fn owner_schema_summary(&self, operation: &OperationRef) -> Option<OwnerSchemaSummaryV1> {
        let descriptor = self.owner_schemas.get(operation)?;
        Some(OwnerSchemaSummaryV1 {
            schema_revision: descriptor.pinned.schema.schema_revision,
            schema_hash: descriptor.pinned.fingerprint.as_str().to_owned(),
            build_id: descriptor.build_id.clone(),
            route_declared: descriptor.route_declared,
            input_ports: descriptor.pinned.schema.inputs.len(),
            output_ports: descriptor.pinned.schema.outputs.len(),
            verification: "structurally_valid_only",
        })
    }

    pub fn owner_schema_detail(
        &self,
        operation: &OperationRef,
    ) -> Result<Option<OwnerSchemaDescriptionV1>, ParameterError> {
        let Some(descriptor) = self.owner_schemas.get(operation) else {
            return Ok(None);
        };
        let describe =
            |dto: &OwnerDtoDescriptorV3| -> Result<OwnerDtoDescriptionV1, ParameterError> {
                let (format, json_schema) = match dto.format {
                    OwnerDtoDescriptorFormatV3::JsonSchema2020_12 => (
                        "json_schema_2020_12",
                        Some(
                            serde_json::from_slice(&dto.descriptor_bytes)
                                .map_err(|_| ParameterError::Encoding)?,
                        ),
                    ),
                    OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet => {
                        ("protobuf_file_descriptor_set", None)
                    }
                };
                Ok(OwnerDtoDescriptionV1 {
                    schema_id: dto.schema_id.clone(),
                    revision: dto.revision,
                    format,
                    descriptor_blake3: owner_content_hash(&dto.descriptor_bytes),
                    json_schema,
                })
            };
        let schema = &descriptor.pinned.schema;
        let inputs = schema
            .inputs
            .iter()
            .map(|(port, dto)| Ok((port.clone(), describe(dto)?)))
            .collect::<Result<_, ParameterError>>()?;
        let outputs = schema
            .outputs
            .iter()
            .map(|(port, dto)| Ok((port.clone(), describe(dto)?)))
            .collect::<Result<_, ParameterError>>()?;
        Ok(Some(OwnerSchemaDescriptionV1 {
            summary: self
                .owner_schema_summary(operation)
                .ok_or(ParameterError::UnknownOperation)?,
            inputs,
            outputs,
            failure: describe(&schema.failure)?,
        }))
    }

    fn descriptor(
        &self,
        operation: &OperationRef,
        contract_hash: &ContractHash,
        schema: Value,
    ) -> Result<ParameterDescriptor, ParameterError> {
        let contract = self
            .contracts
            .contract(operation)
            .ok_or(ParameterError::UnknownOperation)?;
        if contract.fingerprint()? != *contract_hash {
            return Err(ParameterError::MismatchedContract);
        }
        if self.parameters.contains_key(operation) {
            return Err(ParameterError::Duplicate);
        }
        if schema.get("type").and_then(Value::as_str) != Some("object") {
            return Err(ParameterError::InvalidSchema);
        }
        let encoded = serde_json::to_vec(&schema).map_err(|_| ParameterError::Encoding)?;
        Ok(ParameterDescriptor {
            contract_hash: contract_hash.clone(),
            schema_hash: owner_content_hash(&encoded),
            schema,
            local_decoder: None,
        })
    }

    pub fn describe(&self, operation: &OperationRef) -> Option<ParameterDescription> {
        let descriptor = self.parameters.get(operation)?;
        Some(ParameterDescription {
            json_schema: descriptor.schema.clone(),
            schema_hash: descriptor.schema_hash.clone(),
            verification: if descriptor.local_decoder.is_some() {
                "typed_local"
            } else {
                "requires_owner_validate_only"
            },
        })
    }

    pub fn validate(
        &self,
        operation: &OperationRef,
        parameters: &RecipeParameters,
    ) -> Result<CheckedParameters, ParameterError> {
        let value = &parameters.0;
        let descriptor = self
            .parameters
            .get(operation)
            .ok_or(ParameterError::MissingSchema)?;
        let contract = self
            .contracts
            .contract(operation)
            .ok_or(ParameterError::UnknownOperation)?;
        if contract.fingerprint()? != descriptor.contract_hash {
            return Err(ParameterError::MismatchedContract);
        }
        if !value.is_object() {
            return Err(ParameterError::InvalidParameters);
        }
        let bytes = match &descriptor.local_decoder {
            Some(decode) => decode(value).map_err(|_| ParameterError::InvalidParameters)?,
            None => serde_json::to_vec(value).map_err(|_| ParameterError::Encoding)?,
        };
        // Bind both the exact trusted schema and canonical parameter bytes.
        // The live owner must independently check the typed command/receipt.
        let digest = owner_content_hash(
            &serde_json::to_vec(&(&descriptor.schema_hash, &bytes))
                .map_err(|_| ParameterError::Encoding)?,
        );
        Ok(CheckedParameters {
            digest,
            verification: if descriptor.local_decoder.is_some() {
                "typed_local"
            } else {
                "requires_owner_validate_only"
            },
        })
    }
}

/// These known in-process pure semantic operations have no configurable
/// command parameters. Their *artifact inputs* retain their concrete DTOs.
/// Do not assume every future pure semantic operation has no parameters: its
/// independently registered owner must explicitly publish its own schema.
pub fn installed_semantic_operation_catalog(
    contracts: ContractCatalog,
) -> Result<SiteArchitectCatalog, ParameterError> {
    let mut installed = SiteArchitectCatalog::new(contracts);
    let known_operations = [
        LayerRoute::contract().reference,
        EntitySpans::contract().reference,
        CanonicalizeMentions::contract().reference,
        seo_domain::extraction::contextual::LocateSpans::contract().reference,
        seo_domain::extraction::contextual::MatchMentions::contract().reference,
        EditorialTopics::contract().reference,
        OperationalEntities::contract().reference,
    ];
    for operation in known_operations {
        let fingerprint = installed
            .catalog()
            .contract(&operation)
            .ok_or(ParameterError::UnknownOperation)?
            .fingerprint()?;
        installed.register_local::<NoParameters>(
            &operation,
            &fingerprint,
            json!({ "type": "object", "additionalProperties": false }),
        )?;
    }
    Ok(installed)
}
