//! Shared typed Web preflight and owner-authored structural schemas.
//! This boundary performs no DNS, HTTP, persistence, route installation or
//! admission. The future Activity must attest History and operator authority
//! independently, then revalidate the very same typed request.
use std::collections::BTreeMap;

use operation_protocol::{
    decode_unique_schema_json, ArtifactSchema, ArtifactTypeId, Operation, OperationRef,
    OwnerDtoDescriptorFormatV3, OwnerDtoDescriptorV3, OwnerOperationSchemaV3, OwnerSchemaErrorV3,
    OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PlanError,
    RunScope, DAG_MAX_INPUT_BYTES, OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::site_crawl::{
    CrawlFrontierV1, SiteCrawlPolicyErrorV1, SiteCrawlRequestV1, WebSiteCrawlV1,
};
use crate::{
    validate_static_web_fetch_request_v1, WebFetchPolicyError, WebFetchRequestV1,
    WebPublicPageFetchV1,
};

#[derive(Debug, PartialEq, Eq, Error)]
pub enum WebPreflightError {
    #[error("unknown Web operation or revision")]
    UnknownOperation,
    #[error("invalid or oversized Web input")]
    InvalidInput,
    #[error("Web request tenant differs from execution scope")]
    TenantMismatch,
    #[error("Web validation envelope differs from the exact operation contract")]
    InvalidEnvelope,
    #[error(transparent)]
    Page(#[from] WebFetchPolicyError),
    #[error(transparent)]
    Crawl(#[from] SiteCrawlPolicyErrorV1),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebRequestV1 {
    Page(WebFetchRequestV1),
    Crawl(SiteCrawlRequestV1),
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, WebPreflightError> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(WebPreflightError::InvalidInput);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| WebPreflightError::InvalidInput)?;
    serde_json::from_value(value).map_err(|_| WebPreflightError::InvalidInput)
}

fn check_scope(tenant: &str, scope: &RunScope) -> Result<(), WebPreflightError> {
    if scope.run_id.trim().is_empty() || tenant != scope.tenant_id {
        return Err(WebPreflightError::TenantMismatch);
    }
    Ok(())
}

pub fn decode_web_request(
    operation: &OperationRef,
    bytes: &[u8],
    scope: &RunScope,
) -> Result<WebRequestV1, WebPreflightError> {
    if operation == &WebPublicPageFetchV1::contract().reference {
        let input: WebFetchRequestV1 = decode(bytes)?;
        check_scope(&input.tenant_id, scope)?;
        validate_static_web_fetch_request_v1(&input)?;
        return Ok(WebRequestV1::Page(input));
    }
    if operation == &WebSiteCrawlV1::contract().reference {
        let input: SiteCrawlRequestV1 = decode(bytes)?;
        check_scope(&input.seed.tenant_id, scope)?;
        CrawlFrontierV1::new(input.clone())?;
        return Ok(WebRequestV1::Crawl(input));
    }
    Err(WebPreflightError::UnknownOperation)
}

/// The pure part of owner ValidateOnly. It never grants the actual effect.
/// Each operation can be supplied its own external request without running
/// the other Web operation. Produced inputs are not admitted by this gate.
pub fn validate_web_owner_request(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, WebPreflightError> {
    request
        .validate_shape()
        .map_err(|_| WebPreflightError::InvalidEnvelope)?;
    let contract = if request.operation == WebPublicPageFetchV1::contract().reference {
        WebPublicPageFetchV1::contract()
    } else if request.operation == WebSiteCrawlV1::contract().reference {
        WebSiteCrawlV1::contract()
    } else {
        return Err(WebPreflightError::UnknownOperation);
    };
    if request.owner != contract.owner
        || request.contract_hash
            != contract
                .fingerprint()
                .map_err(|_| WebPreflightError::InvalidEnvelope)?
        || request.input_schemas != contract.inputs
        || request.command_bytes != b"{}"
        || !request.produced_input_ports.is_empty()
        || request.external_inputs.len() != 1
    {
        return Err(WebPreflightError::InvalidEnvelope);
    }
    let input = request
        .external_inputs
        .values()
        .next()
        .ok_or(WebPreflightError::InvalidEnvelope)?;
    decode_web_request(&request.operation, &input.payload, &request.scope)?;
    OwnerValidationResultV1::accepted(request).map_err(|_| WebPreflightError::InvalidEnvelope)
}

fn descriptor<T: JsonSchema>(
    artifact: &ArtifactSchema,
    input: bool,
) -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3> {
    let settings = SchemaSettings::draft2020_12();
    let generator = if input {
        settings.for_deserialize()
    } else {
        settings.for_serialize()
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

fn schema<O>(failure_id: &str) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
where
    O: Operation,
    O::Input: JsonSchema,
    O::Output: JsonSchema,
    O::Failure: JsonSchema,
{
    let contract = O::contract();
    if contract.inputs.len() != 1 || contract.outputs.len() != 1 {
        return Err(OwnerSchemaErrorV3::PortDescriptorMismatch);
    }
    let (input, input_schema) = contract
        .inputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    let (output, output_schema) = contract
        .outputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::from([(input.clone(), descriptor::<O::Input>(input_schema, true)?)]),
        outputs: BTreeMap::from([(
            output.clone(),
            descriptor::<O::Output>(output_schema, false)?,
        )]),
        failure: descriptor::<O::Failure>(
            &ArtifactSchema {
                id: ArtifactTypeId::from(failure_id),
                revision: 1,
            },
            false,
        )?,
    }
    .seal(&contract)
}

/// Generated from the real compiled DTOs, not from an untrusted manifest.
/// Source descriptors do not imply an installed worker or a live receipt.
pub fn web_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let entries = [
        schema::<WebPublicPageFetchV1>("web.public_fetch_failure")?,
        schema::<WebSiteCrawlV1>("web.site_crawl_failure")?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

/// Typed owner output readback. The bytes are still untrusted until their
/// SQL receipt and immutable archive references have been verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebResultV1 {
    Page(crate::WebPageSnapshotV1),
    Crawl(crate::site_crawl::SiteCrawlResultV1),
}

/// Validate saved output bytes against the exact owner-native request and
/// canonical typed serialization before reusing a committed receipt.
pub fn decode_web_result_bytes(
    request: &WebRequestV1,
    bytes: &[u8],
) -> Result<WebResultV1, WebPreflightError> {
    use crate::site_crawl::SiteCrawlResultV1;
    use crate::WebPageSnapshotV1;

    if bytes.len() > operation_protocol::DAG_MAX_RESULT_BYTES {
        return Err(WebPreflightError::InvalidInput);
    }
    match request {
        WebRequestV1::Page(input) => {
            let output: WebPageSnapshotV1 = decode(bytes)?;
            if output.tenant_id != input.tenant_id
                || output.source_url != input.source_url
                || output.body_bytes > input.max_response_bytes
                || output.snapshot_key.is_empty()
                || output.evidence_key.is_empty()
                || serde_json::to_vec(&output).ok().as_deref() != Some(bytes)
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Page(output))
        }
        WebRequestV1::Crawl(input) => {
            let output: SiteCrawlResultV1 = decode(bytes)?;
            if output.tenant_id != input.seed.tenant_id
                || output.pages.len() != usize::from(output.progress.attempted_pages)
                || output.progress.attempted_pages > input.max_pages
                || output.progress.observed_body_bytes > input.max_total_bytes
                || output.progress.elapsed_millis > u64::from(input.max_total_seconds) * 1000
                || output.pages.iter().any(|page| {
                    page.target.depth > input.max_depth
                        || page.snapshot_key.is_empty()
                        || page.evidence_key.is_empty()
                })
                || serde_json::to_vec(&output).ok().as_deref() != Some(bytes)
            {
                return Err(WebPreflightError::InvalidInput);
            }
            Ok(WebResultV1::Crawl(output))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope() -> RunScope {
        RunScope {
            tenant_id: "tenant-a".into(),
            run_id: "run-a".into(),
        }
    }

    fn page() -> serde_json::Value {
        json!({
            "tenant_id": "tenant-a",
            "source_url": "https://example.org/",
            "allowed_hosts": ["example.org"],
            "max_response_bytes": 1024,
            "max_redirects": 1,
            "timeout_seconds": 5
        })
    }

    fn crawl() -> serde_json::Value {
        json!({
            "seed": page(),
            "max_pages": 2,
            "max_depth": 1,
            "max_total_bytes": 2048,
            "max_total_seconds": 10
        })
    }

    fn parse(
        operation: &OperationRef,
        input: &serde_json::Value,
    ) -> Result<WebRequestV1, WebPreflightError> {
        decode_web_request(operation, &serde_json::to_vec(input).unwrap(), &scope())
    }

    #[test]
    fn both_requests_are_independent_and_reject_cross_operation_input() {
        let fetch = WebPublicPageFetchV1::contract().reference;
        let site = WebSiteCrawlV1::contract().reference;
        assert!(matches!(parse(&fetch, &page()), Ok(WebRequestV1::Page(_))));
        assert!(matches!(parse(&site, &crawl()), Ok(WebRequestV1::Crawl(_))));
        assert!(parse(&fetch, &crawl()).is_err());
        assert!(parse(&site, &page()).is_err());
        let mut unknown = site;
        unknown.revision += 1;
        assert_eq!(
            parse(&unknown, &crawl()),
            Err(WebPreflightError::UnknownOperation)
        );
    }

    #[test]
    fn wrong_tenant_unknown_fields_duplicate_keys_and_invalid_limits_fail_closed() {
        let fetch = WebPublicPageFetchV1::contract().reference;
        let site = WebSiteCrawlV1::contract().reference;
        let mut input = crawl();
        input["seed"]["tenant_id"] = json!("foreign");
        assert_eq!(parse(&site, &input), Err(WebPreflightError::TenantMismatch));
        input = crawl();
        input["operator_policy"] = json!({});
        assert_eq!(parse(&site, &input), Err(WebPreflightError::InvalidInput));
        input = crawl();
        input["max_pages"] = json!(0);
        assert!(matches!(
            parse(&site, &input),
            Err(WebPreflightError::Crawl(_))
        ));
        let mut invalid_page = page();
        invalid_page["source_url"] = json!("https://127.0.0.1/");
        assert!(matches!(
            parse(&fetch, &invalid_page),
            Err(WebPreflightError::Page(_))
        ));
        let duplicate = br#"{"seed":{"tenant_id":"tenant-a","tenant_id":"foreign"}}"#;
        assert_eq!(
            decode_web_request(&site, duplicate, &scope()),
            Err(WebPreflightError::InvalidInput)
        );
    }

    #[test]
    fn schemas_pin_each_real_input_output_and_failure() {
        let catalog = web_owner_schemas().unwrap();
        assert_eq!(catalog.len(), 2);
        for contract in [WebPublicPageFetchV1::contract(), WebSiteCrawlV1::contract()] {
            let pinned = &catalog[&contract.reference];
            pinned.validate(&contract).unwrap();
            assert_eq!(pinned.schema.inputs.len(), 1);
            assert_eq!(pinned.schema.outputs.len(), 1);
            let failure = String::from_utf8_lossy(&pinned.schema.failure.descriptor_bytes);
            assert!(failure.contains("archive"));
        }
    }
}
