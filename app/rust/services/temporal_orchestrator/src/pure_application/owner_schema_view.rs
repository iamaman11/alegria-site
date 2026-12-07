//! Read-only projection of actual installed V3 descriptor bytes.

use serde::Serialize;

#[derive(Serialize)]
pub(super) struct OwnerSchemaView {
    fingerprint: operation_protocol::ContractHash,
    inputs: std::collections::BTreeMap<operation_protocol::PortId, OwnerDtoView>,
    outputs: std::collections::BTreeMap<operation_protocol::PortId, OwnerDtoView>,
    failure: OwnerDtoView,
}

#[derive(Serialize)]
struct OwnerDtoView {
    schema_id: operation_protocol::ArtifactTypeId,
    revision: u32,
    #[serde(flatten)]
    descriptor: OwnerDescriptor,
}

#[derive(Serialize)]
#[serde(tag = "format", rename_all = "snake_case")]
enum OwnerDescriptor {
    JsonSchema2020_12 { json_schema: serde_json::Value },
    ProtobufFileDescriptorSet { descriptor_hex: String },
}

impl OwnerDtoView {
    fn from_descriptor(
        dto: &operation_protocol::owner_schema_v3::OwnerDtoDescriptorV3,
    ) -> anyhow::Result<Self> {
        use operation_protocol::owner_schema_v3::OwnerDtoDescriptorFormatV3;
        let descriptor = match dto.format {
            OwnerDtoDescriptorFormatV3::JsonSchema2020_12 => OwnerDescriptor::JsonSchema2020_12 {
                json_schema: operation_protocol::decode_unique_schema_json(&dto.descriptor_bytes)?,
            },
            OwnerDtoDescriptorFormatV3::ProtobufFileDescriptorSet => {
                OwnerDescriptor::ProtobufFileDescriptorSet {
                    descriptor_hex: hex::encode(&dto.descriptor_bytes),
                }
            }
        };
        Ok(Self {
            schema_id: dto.schema_id.clone(),
            revision: dto.revision,
            descriptor,
        })
    }
}

impl OwnerSchemaView {
    pub(super) fn from_pin(
        pin: &operation_protocol::owner_schema_v3::PinnedOwnerOperationSchemaV3,
    ) -> anyhow::Result<Self> {
        let ports = |entries: &std::collections::BTreeMap<
            operation_protocol::PortId,
            operation_protocol::owner_schema_v3::OwnerDtoDescriptorV3,
        >| {
            entries
                .iter()
                .map(|(port, dto)| Ok((port.clone(), OwnerDtoView::from_descriptor(dto)?)))
                .collect::<anyhow::Result<std::collections::BTreeMap<_, _>>>()
        };
        Ok(Self {
            fingerprint: pin.fingerprint.clone(),
            inputs: ports(&pin.schema.inputs)?,
            outputs: ports(&pin.schema.outputs)?,
            failure: OwnerDtoView::from_descriptor(&pin.schema.failure)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::owner_schema_v3::{OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3};

    #[test]
    fn actual_json_descriptor_is_returned_as_schema_not_opaque_fingerprint() {
        let dto = OwnerDtoDescriptorV3 {
            schema_id: "example.input".into(),
            revision: 1,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: br#"{"type":"object","properties":{"name":{"type":"string"}}}"#
                .to_vec(),
        };
        let view = serde_json::to_value(OwnerDtoView::from_descriptor(&dto).unwrap()).unwrap();
        assert_eq!(view["json_schema"]["properties"]["name"]["type"], "string");
        assert_eq!(view["format"], "json_schema2020_12");
        assert_eq!(view["schema_id"], "example.input");
    }

    #[test]
    fn infallible_descriptor_remains_boolean_false() {
        let dto = OwnerDtoDescriptorV3 {
            schema_id: "example.failure".into(),
            revision: 1,
            format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
            descriptor_bytes: b"false".to_vec(),
        };
        let view = serde_json::to_value(OwnerDtoView::from_descriptor(&dto).unwrap()).unwrap();
        assert_eq!(view["json_schema"], false);
    }
}
