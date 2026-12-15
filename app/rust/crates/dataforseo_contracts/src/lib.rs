//! Provider-owned typed contract for one Google Organic Standard paid SERP task.
//!
//! This crate deliberately contains no HTTP client, credential, database,
//! Temporal SDK, worker registration or effect dispatcher. A parameter check
//! does NOT authorize even one DataForSEO request: the independent owner must
//! first validate its concrete command, tenant, cost budget and durable task
//! claim against real Temporal History and operator admission.

use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{
    AdmittedArtifactV1, ArtifactBinding, ArtifactSchema, ArtifactTypeId, EffectId,
    IdempotencyPolicy, Operation, OperationContract, OperationId, OperationOwnerId, OperationRef,
    OwnerInvocationV1, OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerRouteV1,
    PortId, RunScope, TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1,
};
use serde::{Deserialize, Serialize};

use crate::serp_target::SerpTarget;
use thiserror::Error;
use url::Url;

pub mod demand;
pub mod demand_wire;
pub mod money;
pub mod research;
pub mod serp_target;

pub const OPERATION_ID: &str = "dataforseo.google_organic.search";
pub const OPERATION_REVISION: u32 = 2;
pub const OWNER_ID: &str = "dataforseo";
pub const INPUT_PORT: &str = "query";
pub const OUTPUT_PORT: &str = "organic_serp";
pub const INPUT_ARTIFACT_TYPE: &str = "dataforseo.google_organic.query";
pub const OUTPUT_ARTIFACT_TYPE: &str = "dataforseo.google_organic.discovery";
pub const PAID_EFFECT_ID: &str = "dataforseo.google_organic.paid_task_post";
/// Google Organic SERP query/discovery schema. Keyword demand contracts remain v1.
pub const SERP_SCHEMA_REVISION: u16 = 2;
pub const SCHEMA_REVISION: u16 = 1;

/// A deliberately low per-task ceiling until a separate operator-authorized
/// project budget exists. This is only an INPUT LIMIT, never a price estimate
/// or evidence that the provider will charge less than this amount.
pub const MAX_REQUEST_COST_USD_MICROS: u64 = 10_000_000;
const MAX_SERP_KEYWORD_CHARS: usize = 700;
const MAX_SERP_DEPTH: u32 = 100;
pub const MAX_DISCOVERY_OUTPUT_BYTES: usize = 512 * 1024;
/// Distinct owner Task Queue: the coordinator and other owners cannot poll it.
pub const DATAFORSEO_OWNER_QUEUE_V1: &str = "alegria-dataforseo-owner-v1";
pub const DATAFORSEO_ACTIVITY_QUEUE_V1: &str = "alegria-dataforseo-owner-activities-v1";
pub const DATAFORSEO_OPERATOR_SIGNAL_V1: &str = "operator_admission_ready_dataforseo_v1";

/// Concrete, versioned provider parameters. No credentials, endpoint URL,
/// Task Queue or authority fields can be supplied from the recipe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataForSeoGoogleOrganicSearchInputV2 {
    #[schemars(extend("const" = SERP_SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub scope: RunScope,
    #[schemars(length(min = 1, max = MAX_SERP_KEYWORD_CHARS))]
    pub keyword: String,
    #[schemars(length(min = 2, max = 8), regex(pattern = "^[a-z]+(-[a-z]+)?$"))]
    pub language_code: String,
    #[schemars(range(min = 1))]
    pub location_code: i64,
    #[schemars(range(min = 1, max = MAX_SERP_DEPTH))]
    pub depth: u32,
    pub target: SerpTarget,
    #[schemars(range(min = 1, max = MAX_REQUEST_COST_USD_MICROS))]
    pub max_cost_usd_micros: u64,
}

/// A discovery result is NOT a verified claim about a website or consumer.
/// Actual page observations must originate from separately authenticated
/// fetches, not SERP titles and snippets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DataForSeoSourceStatusV1 {
    SerpDiscoveryOnly,
    /// Offline/physical integration fixture, never authenticated provider data.
    StubFixtureOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataForSeoOrganicHitV1 {
    /// Rank among organic results, never absolute SERP position.
    pub rank: u32,
    pub title: String,
    pub source_url: String,
    pub domain_norm: String,
    pub snippet: String,
}

/// Result shape for a future independently admitted provider owner. A
/// provider response hash is not proof of source/owner authenticity by itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataForSeoGoogleOrganicSearchOutputV2 {
    #[schemars(extend("const" = SERP_SCHEMA_REVISION))]
    pub schema_revision: u16,
    pub target: SerpTarget,
    pub source_status: DataForSeoSourceStatusV1,
    #[schemars(length(min = 1, max = 128))]
    pub provider_task_id: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub provider_response_hash: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub input_hash: String,
    pub provider_reported_cost_usd_micros: Option<u64>,
    pub organic_results: Vec<DataForSeoOrganicHitV1>,
}

/// Closed paid Activity failure codes shared by the contract and native owner.
/// Retain the stable Temporal messages; never expose raw HTTP/SQL errors.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DataForSeoPaidFailureV1 {
    #[error("dataforseo.paid.admission_denied")]
    AdmissionDenied,
    #[error("dataforseo.paid.budget_denied")]
    BudgetDenied,
    #[error("dataforseo.paid.provider_unavailable")]
    ProviderUnavailable,
    #[error("dataforseo.paid.outcome_unknown")]
    OutcomeUnknown,
    #[error("dataforseo.paid.task_pending")]
    Pending,
    #[error("dataforseo.paid.read_unavailable")]
    ReadUnavailable,
    #[error("dataforseo.paid.evidence_invalid")]
    EvidenceInvalid,
    #[error("dataforseo.paid.ledger_unavailable")]
    LedgerUnavailable,
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for DataForSeoPaidFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::AdmissionDenied => "dataforseo.paid.admission_denied",
            Self::BudgetDenied => "dataforseo.paid.budget_denied",
            Self::ProviderUnavailable => "dataforseo.paid.provider_unavailable",
            Self::OutcomeUnknown => "dataforseo.paid.outcome_unknown",
            Self::Pending => "dataforseo.paid.task_pending",
            Self::ReadUnavailable => "dataforseo.paid.read_unavailable",
            Self::EvidenceInvalid => "dataforseo.paid.evidence_invalid",
            Self::LedgerUnavailable => "dataforseo.paid.ledger_unavailable",
        }
    }
}

impl DataForSeoPaidFailureV1 {
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::ReadUnavailable | Self::LedgerUnavailable
        )
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DataForSeoContractError {
    #[error("unsupported DataForSEO operation input revision")]
    Revision,
    #[error("DataForSEO input run or tenant does not match the expected run scope")]
    Scope,
    #[error("DataForSEO keyword is empty, malformed or too long")]
    Keyword,
    #[error("DataForSEO language code is invalid")]
    Language,
    #[error("DataForSEO location code must be positive")]
    Location,
    #[error("DataForSEO depth is outside the supported 1..=100 range")]
    Depth,
    #[error("DataForSEO maximum cost is zero or exceeds the per-task safety ceiling")]
    CostCap,
    #[error("DataForSEO typed parameter encoding failed")]
    Encoding,
    #[error("DataForSEO provider discovery result has an invalid shape or exceeds bounds")]
    InvalidDiscovery,
    #[error("DataForSEO owner rejects foreign, produced or inconsistent Temporal input")]
    InvalidOwnerInvocation,
    #[error("DataForSEO ValidateOnly rejects foreign or mismatched typed input")]
    InvalidOwnerValidation,
    #[error(transparent)]
    Paid(#[from] DataForSeoPaidFailureV1),
}

impl operation_protocol::OwnerFailureSchema for DataForSeoContractError {
    const SCHEMA_ID: &'static str = "dataforseo.google_organic.failure";
    const SCHEMA_REVISION: u32 = 1;
}

/// No accepted provider spend or owner ValidateOnly Child is implied.
/// A caller-supplied `expected_scope` is NOT an authenticated tenant token:
/// the future owner must independently derive that scope from exact History.
#[derive(Debug, Clone, Serialize)]
pub struct DataForSeoParameterPreflightV2 {
    pub schema_revision: u16,
    pub target: SerpTarget,
    pub status: &'static str,
    pub parameter_hash: String,
    pub declared_max_cost_usd_micros: u64,
    pub owner_admission: &'static str,
    pub source_authentication: &'static str,
    pub execution: &'static str,
}

pub struct DataForSeoGoogleOrganicSearchV2;

/// Local type check only. The placeholder build-id is intentionally NOT an
/// operator deployment credential, and cannot authorize an HTTP request.
fn typecheck_route<O: Operation>(
) -> Result<(OperationContract, PinnedOwnerRouteV1), DataForSeoContractError> {
    let contract = O::contract();
    let fingerprint = contract
        .fingerprint()
        .map_err(|_| DataForSeoContractError::InvalidOwnerInvocation)?;
    let route = PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: fingerprint,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.to_owned(),
        task_queue: DATAFORSEO_OWNER_QUEUE_V1.to_owned(),
        build_id: "dataforseo-owner-v2-local-typecheck-not-authority".to_owned(),
    };
    Ok((contract, route))
}

/// Common provider-local typed decode, not authorization. The effect owner
/// must independently check the actual server History and durable grant.
fn decode_owner_invocation<O: Operation>(
    invocation: &OwnerInvocationV1,
    input_port: &str,
) -> Result<O::Input, DataForSeoContractError> {
    let (contract, route) = typecheck_route::<O>()?;
    let mut catalog = TrustedRouteCatalog::default();
    catalog
        .register(contract, route)
        .map_err(|_| DataForSeoContractError::InvalidOwnerInvocation)?;
    invocation
        .verify_integrity(&catalog)
        .map_err(|_| DataForSeoContractError::InvalidOwnerInvocation)?;
    let bound = invocation
        .bound_inputs
        .get(&PortId::from(input_port))
        .ok_or(DataForSeoContractError::InvalidOwnerInvocation)?;
    if !matches!(&bound.source, ArtifactBinding::External { .. })
        || bound.produced_evidence.is_some()
        || bound.artifact.payload != invocation.command_bytes
    {
        return Err(DataForSeoContractError::InvalidOwnerInvocation);
    }
    serde_json::from_slice(&invocation.command_bytes).map_err(|_| DataForSeoContractError::Encoding)
}

/// Provider-local ValidateOnly decodes the exact approved external bytes,
/// with the same contract/owner/port checks for all DataForSEO actions.
fn decode_owner_validation<O: Operation>(
    request: &OwnerValidationRequestV1,
    input_port: &str,
) -> Result<O::Input, DataForSeoContractError> {
    request
        .validate_shape()
        .map_err(|_| DataForSeoContractError::InvalidOwnerValidation)?;
    let (contract, route) = typecheck_route::<O>()?;
    let port = PortId::from(input_port);
    if request.operation != contract.reference
        || request.owner != contract.owner
        || request.contract_hash != route.contract_hash
        || request.input_schemas != contract.inputs
        || !request.produced_input_ports.is_empty()
        || request.external_inputs.len() != 1
    {
        return Err(DataForSeoContractError::InvalidOwnerValidation);
    }
    let expected: &AdmittedArtifactV1 = request
        .external_inputs
        .get(&port)
        .ok_or(DataForSeoContractError::InvalidOwnerValidation)?;
    if expected.payload != request.command_bytes {
        return Err(DataForSeoContractError::InvalidOwnerValidation);
    }
    serde_json::from_slice(&request.command_bytes).map_err(|_| DataForSeoContractError::Encoding)
}

pub fn verify_dataforseo_owner_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<DataForSeoGoogleOrganicSearchInputV2, DataForSeoContractError> {
    let query = decode_owner_invocation::<DataForSeoGoogleOrganicSearchV2>(invocation, INPUT_PORT)?;
    validate_parameters_only(&query, &invocation.checked_dispatch.scope)?;
    Ok(query)
}

pub fn validate_dataforseo_owner_request(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, DataForSeoContractError> {
    let query = decode_owner_validation::<DataForSeoGoogleOrganicSearchV2>(request, INPUT_PORT)?;
    validate_parameters_only(&query, &request.scope)?;
    OwnerValidationResultV1::accepted(request)
        .map_err(|_| DataForSeoContractError::InvalidOwnerValidation)
}

impl Operation for DataForSeoGoogleOrganicSearchV2 {
    type Input = DataForSeoGoogleOrganicSearchInputV2;
    type Output = DataForSeoGoogleOrganicSearchOutputV2;
    type Failure = DataForSeoContractError;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "dataforseo.google_organic.search".into(),
                revision: 2,
            },
            owner: OperationOwnerId(OWNER_ID.to_owned()),
            inputs: BTreeMap::from([(
                PortId(INPUT_PORT.to_owned()),
                ArtifactSchema {
                    id: ArtifactTypeId(INPUT_ARTIFACT_TYPE.to_owned()),
                    revision: u32::from(SERP_SCHEMA_REVISION),
                },
            )]),
            outputs: BTreeMap::from([(
                PortId(OUTPUT_PORT.to_owned()),
                ArtifactSchema {
                    id: ArtifactTypeId(OUTPUT_ARTIFACT_TYPE.to_owned()),
                    revision: u32::from(SERP_SCHEMA_REVISION),
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId(PAID_EFFECT_ID.to_owned())]),
            // Until a V2 tenant- and History-bound durable paid-task fence
            // exists, an ambiguous response must NEVER trigger an auto-retry.
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

/// Owner-authored V3 schema derived from the exact compiled DTOs. This
/// declaration cannot issue a paid grant or authenticate a discovery.
pub fn dataforseo_owner_schema_v3(
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
{
    operation_protocol::owner_schema_json::typed_owner_schema::<DataForSeoGoogleOrganicSearchV2>()
}

// Demand and research operations intentionally retain distinct historical
// failure IDs even when they share the same Rust error type.
fn owner_schema_v3<O: Operation>(
    failure_id: &str,
) -> Result<operation_protocol::PinnedOwnerOperationSchemaV3, operation_protocol::OwnerSchemaErrorV3>
where
    O::Input: schemars::JsonSchema,
    O::Output: schemars::JsonSchema,
    O::Failure: schemars::JsonSchema,
{
    use operation_protocol::owner_schema_json::{descriptor, owner_schema, WireRole};
    owner_schema::<O>(descriptor::<O::Failure>(
        &ArtifactSchema {
            id: failure_id.into(),
            revision: 1,
        },
        WireRole::SerializeFailure,
    )?)
}

fn valid_request_scope(scope: &RunScope, expected: &RunScope) -> bool {
    uuid::Uuid::parse_str(&scope.run_id).is_ok_and(|run| scope.run_id == run.to_string())
        && scope == expected
        && !scope.tenant_id.is_empty()
        && scope.tenant_id.len() <= 256
        && scope.tenant_id.trim() == scope.tenant_id
        && !scope.tenant_id.chars().any(char::is_control)
}

fn valid_language_code(language: &str) -> bool {
    (2..=8).contains(&language.len())
        && !language.starts_with('-')
        && !language.ends_with('-')
        && language.bytes().filter(|byte| *byte == b'-').count() <= 1
        && language
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
}

/// Reusable pure DTO preflight for the future owner, not owner admission.
/// Returns only a digest and explicit pending state, never query text.
pub fn validate_parameters_only(
    input: &DataForSeoGoogleOrganicSearchInputV2,
    expected_scope: &RunScope,
) -> Result<DataForSeoParameterPreflightV2, DataForSeoContractError> {
    if input.schema_revision != SERP_SCHEMA_REVISION {
        return Err(DataForSeoContractError::Revision);
    }
    if !valid_request_scope(&input.scope, expected_scope) {
        return Err(DataForSeoContractError::Scope);
    }
    // DataForSEO Google Organic task_post documents a 700-character maximum;
    // do not accept an input that the actual paid provider will reject.
    if input.keyword.is_empty()
        || input.keyword.chars().count() > MAX_SERP_KEYWORD_CHARS
        || input.keyword.trim() != input.keyword
        || input.keyword.chars().any(char::is_control)
    {
        return Err(DataForSeoContractError::Keyword);
    }
    if !valid_language_code(&input.language_code) {
        return Err(DataForSeoContractError::Language);
    }
    if input.location_code <= 0 {
        return Err(DataForSeoContractError::Location);
    }
    if !(1..=MAX_SERP_DEPTH).contains(&input.depth) {
        return Err(DataForSeoContractError::Depth);
    }
    if !(1..=MAX_REQUEST_COST_USD_MICROS).contains(&input.max_cost_usd_micros) {
        return Err(DataForSeoContractError::CostCap);
    }
    let parameter_bytes =
        serde_json::to_vec(input).map_err(|_| DataForSeoContractError::Encoding)?;
    Ok(DataForSeoParameterPreflightV2 {
        schema_revision: SERP_SCHEMA_REVISION,
        target: input.target,
        status: "pending_owner_admission",
        parameter_hash: blake3::hash(&parameter_bytes).to_hex().to_string(),
        declared_max_cost_usd_micros: input.max_cost_usd_micros,
        owner_admission: "not_issued",
        source_authentication: "not_checked",
        execution: "not_started",
    })
}

/// Check the bounded shape of a future owner result, without pretending to
/// authenticate the provider task, webpage contents or real charged amount.
/// Source URLs discovered here are NEVER authority for a crawler to fetch.
pub fn validate_discovery_shape_only(
    result: &DataForSeoGoogleOrganicSearchOutputV2,
    request: &DataForSeoGoogleOrganicSearchInputV2,
) -> Result<(), DataForSeoContractError> {
    let expected_hash =
        blake3::hash(&serde_json::to_vec(request).map_err(|_| DataForSeoContractError::Encoding)?)
            .to_hex()
            .to_string();
    if result.input_hash != expected_hash || result.target != request.target {
        return Err(DataForSeoContractError::InvalidDiscovery);
    }
    validate_discovery_bounds(result, request.depth, request.max_cost_usd_micros)
}

fn validate_discovery_bounds(
    result: &DataForSeoGoogleOrganicSearchOutputV2,
    depth: u32,
    max_cost: u64,
) -> Result<(), DataForSeoContractError> {
    let canonical_hash = |hash: &str| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let task_id = &result.provider_task_id;
    let distinct_ranks = result
        .organic_results
        .iter()
        .map(|hit| hit.rank)
        .collect::<BTreeSet<_>>();
    if result.schema_revision != SERP_SCHEMA_REVISION
        || !canonical_hash(&result.input_hash)
        || !canonical_hash(&result.provider_response_hash)
        || task_id.is_empty()
        || task_id.len() > 128
        || !(match result.source_status {
            DataForSeoSourceStatusV1::SerpDiscoveryOnly => task_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            DataForSeoSourceStatusV1::StubFixtureOnly => {
                task_id.strip_prefix("stub-serp-").is_some_and(|index| {
                    !index.is_empty()
                        && index.len() <= 8
                        && index.bytes().all(|byte| byte.is_ascii_digit())
                })
            }
        })
        || result.organic_results.len() > usize::try_from(depth).unwrap_or(0)
        || distinct_ranks.len() != result.organic_results.len()
        // Even a discovery-only result must report its provider cost. A
        // nullable cost cannot silently imply that a real paid task was free.
        || result.provider_reported_cost_usd_micros.is_none()
        || result
            .provider_reported_cost_usd_micros
            .is_some_and(|amount| amount > max_cost)
        || (result.source_status == DataForSeoSourceStatusV1::StubFixtureOnly
            && result.provider_reported_cost_usd_micros != Some(0))
        || result.organic_results.iter().any(|hit| {
            let direct_source = Url::parse(&hit.source_url).ok().is_some_and(|source| {
                source.scheme() == "https"
                    && source.username().is_empty()
                    && source.password().is_none()
                    && source.fragment().is_none()
                    && source.host_str().is_some_and(|host| {
                        // Never trust an asserted domain alongside a forged
                        // URL. The future HTTPS owner still decides whether
                        // this hostname/IP is safe to fetch.
                        hit.domain_norm == host.to_ascii_lowercase()
                    })
            });
            hit.rank == 0
                || hit.rank > depth
                || hit.title.len() > 4_096
                || hit.snippet.len() > 8_192
                || hit.source_url.len() > 2_048
                || hit.domain_norm.len() > 256
                || !direct_source
                || hit.domain_norm.is_empty()
        })
        || serde_json::to_vec(result)
            .map_err(|_| DataForSeoContractError::Encoding)?
            .len()
            > MAX_DISCOVERY_OUTPUT_BYTES
    {
        return Err(DataForSeoContractError::InvalidDiscovery);
    }
    Ok(())
}

/// Independently persist a completed, authenticated discovery. The PG owner
/// must recover the original typed command and the immutable provider receipt
/// from the same tenant/context; caller-provided hashes are not authority.
pub struct PersistSerpSnapshotV2;

pub const SERP_PERSIST_EFFECT_V2: &str = "postgres.serp_snapshot.persist";
pub const SERP_PERSIST_OPERATION_ID: &str = "seo.serp_snapshot.persist";

/// Validate the externally authored discovery before looking up its original
/// request. A shape check does not authenticate the result or grant a write.
pub fn decode_serp_persist_input(
    bytes: &[u8],
) -> Result<DataForSeoGoogleOrganicSearchOutputV2, SerpPersistFailureV2> {
    use SerpPersistFailureV2 as F;
    if bytes.len() > MAX_DISCOVERY_OUTPUT_BYTES {
        return Err(F::InvalidDiscovery);
    }
    let value =
        operation_protocol::decode_unique_schema_json(bytes).map_err(|_| F::InvalidDiscovery)?;
    let result: DataForSeoGoogleOrganicSearchOutputV2 =
        serde_json::from_value(value).map_err(|_| F::InvalidDiscovery)?;
    if result.source_status != DataForSeoSourceStatusV1::SerpDiscoveryOnly {
        return Err(F::FixtureDenied);
    }
    // The exact depth, input hash and cost limit are verified again
    // against the independently recovered source command before commit.
    validate_discovery_bounds(&result, 100, MAX_REQUEST_COST_USD_MICROS)
        .map_err(|_| F::InvalidDiscovery)?;
    Ok(result)
}

pub fn decode_serp_original_request(
    bytes: &[u8],
) -> Result<DataForSeoGoogleOrganicSearchInputV2, SerpPersistFailureV2> {
    if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
        return Err(SerpPersistFailureV2::InvalidDiscovery);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| SerpPersistFailureV2::InvalidDiscovery)?;
    serde_json::from_value(value).map_err(|_| SerpPersistFailureV2::InvalidDiscovery)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SerpSnapshotV2 {
    pub snapshot_id: uuid::Uuid,
    pub target: SerpTarget,
    pub source_run_id: uuid::Uuid,
    pub source_dispatch_key: String,
    pub source_admission_id: uuid::Uuid,
    pub query: String,
    pub provider_task_id: String,
    pub discovery_sha256: String,
    pub organic_result_count: u32,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SerpPersistFailureV2 {
    #[error("SERP snapshot requires a real provider discovery, not a stub")]
    FixtureDenied,
    #[error("SERP discovery does not match the confirmed provider command")]
    InvalidDiscovery,
    #[error("SERP snapshot source receipt or tenant/context authority denied")]
    SourceDenied,
    #[error("SERP snapshot persistence unavailable")]
    PersistenceUnavailable,
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for SerpPersistFailureV2 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::FixtureDenied => "seo.serp_snapshot.fixture_denied",
            Self::InvalidDiscovery => "seo.serp_snapshot.invalid_discovery",
            Self::SourceDenied => "seo.serp_snapshot.source_denied",
            Self::PersistenceUnavailable => "seo.serp_snapshot.persistence_unavailable",
        }
    }
}

impl Operation for PersistSerpSnapshotV2 {
    type Input = DataForSeoGoogleOrganicSearchOutputV2;
    type Output = SerpSnapshotV2;
    type Failure = SerpPersistFailureV2;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "seo.serp_snapshot.persist".into(),
                revision: 2,
            },
            owner: "postgres_store".into(),
            inputs: BTreeMap::from([(
                "discovery".into(),
                ArtifactSchema {
                    id: OUTPUT_ARTIFACT_TYPE.into(),
                    revision: u32::from(SERP_SCHEMA_REVISION),
                },
            )]),
            outputs: BTreeMap::from([(
                "snapshot".into(),
                ArtifactSchema {
                    id: "seo.serp_snapshot".into(),
                    revision: 2,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from(SERP_PERSIST_EFFECT_V2)]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

/// Shape and original request binding only. This function performs no
/// persistence and does not verify the provider's durable SQL/History proof.
pub fn validate_serp_snapshot_discovery(
    discovery: &DataForSeoGoogleOrganicSearchOutputV2,
    original: &DataForSeoGoogleOrganicSearchInputV2,
) -> Result<(), SerpPersistFailureV2> {
    if discovery.source_status != DataForSeoSourceStatusV1::SerpDiscoveryOnly {
        return Err(SerpPersistFailureV2::FixtureDenied);
    }
    validate_parameters_only(original, &original.scope)
        .map_err(|_| SerpPersistFailureV2::InvalidDiscovery)?;
    validate_discovery_shape_only(discovery, original)
        .map_err(|_| SerpPersistFailureV2::InvalidDiscovery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        checked_execution_key, operation_dag_parent_workflow_id_v2, ArtifactBinding, ArtifactId,
        BoundArtifactV1, CheckedDispatch, OperationInstanceId, PlanHash,
        TemporalExecutionIdentityV4, OWNER_INVOCATION_SCHEMA_REVISION,
    };

    fn valid_input() -> DataForSeoGoogleOrganicSearchInputV2 {
        DataForSeoGoogleOrganicSearchInputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            scope: RunScope {
                tenant_id: "tenant-a".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            keyword: "kitchen installation customer problems".into(),
            language_code: "en".into(),
            location_code: 2840,
            depth: 10,
            target: SerpTarget::Desktop(crate::serp_target::DesktopOs::Windows),
            max_cost_usd_micros: 100_000,
        }
    }

    fn owner_invocation() -> OwnerInvocationV1 {
        let input = valid_input();
        owner_invocation_for::<DataForSeoGoogleOrganicSearchV2>(&input, &input.scope, INPUT_PORT)
    }

    fn owner_invocation_for<O: Operation>(
        input: &O::Input,
        scope: &RunScope,
        input_port: &str,
    ) -> OwnerInvocationV1 {
        let contract = O::contract();
        let bytes = serde_json::to_vec(input).unwrap();
        let port = PortId::from(input_port);
        let artifact_id = ArtifactId::from("fixture-query");
        let bindings = BTreeMap::from([(
            port.clone(),
            BoundArtifactV1 {
                artifact_id: artifact_id.clone(),
                source: ArtifactBinding::External {
                    artifact: artifact_id,
                },
                artifact: AdmittedArtifactV1 {
                    schema: contract.inputs[&port].clone(),
                    scope: scope.clone(),
                    provenance: "fixture-external-not-history-attested".to_owned(),
                    payload: bytes.clone(),
                },
                produced_evidence: None,
            },
        )]);
        let mut dispatch = CheckedDispatch {
            plan_hash: PlanHash("a".repeat(64)),
            scope: scope.clone(),
            instance: OperationInstanceId::from("paid-serp-search"),
            operation: contract.reference,
            owner: contract.owner,
            effects: contract.effects,
            idempotency: contract.idempotency,
            input_hash: String::new(),
            execution_key: String::new(),
        };
        dispatch.input_hash = blake3::hash(
            &operation_protocol::canonical_owner_dispatch_input_bytes(&bindings, &bytes).unwrap(),
        )
        .to_hex()
        .to_string();
        dispatch.execution_key = checked_execution_key(&dispatch, &dispatch.input_hash).unwrap();
        OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "123e4567-e89b-42d3-a456-426614174001".into(),
            },
            checked_dispatch: dispatch,
            command_bytes: bytes,
            bound_inputs: bindings,
        }
    }

    #[test]
    fn owner_validate_only_decodes_exact_external_query() {
        let invocation = owner_invocation();
        assert_eq!(
            verify_dataforseo_owner_invocation(&invocation).unwrap(),
            valid_input()
        );
        let contract = DataForSeoGoogleOrganicSearchV2::contract();
        let contract_hash = contract.fingerprint().unwrap();
        let request = OwnerValidationRequestV1 {
            schema_revision: 1,
            parent: invocation.parent,
            plan_hash: invocation.checked_dispatch.plan_hash,
            scope: invocation.checked_dispatch.scope,
            instance: invocation.checked_dispatch.instance,
            operation: contract.reference,
            owner: contract.owner,
            contract_hash,
            command_bytes: invocation.command_bytes,
            input_schemas: contract.inputs,
            external_inputs: BTreeMap::from([(
                PortId(INPUT_PORT.to_owned()),
                invocation.bound_inputs[&PortId(INPUT_PORT.to_owned())]
                    .artifact
                    .clone(),
            )]),
            produced_input_ports: BTreeSet::new(),
        };
        let validated = validate_dataforseo_owner_request(&request).unwrap();
        validated.verify_success(&request).unwrap();
        let mut forged = request;
        forged.command_bytes.push(0);
        assert!(validate_dataforseo_owner_request(&forged).is_err());
    }

    #[test]
    fn demand_owner_validation_uses_same_checked_external_binding() {
        use crate::demand::*;
        use crate::demand_wire::{validate_demand_owner_request, DemandTaskRequest};

        let scope = valid_input().scope;
        let input = KeywordIdeasRequestV1 {
            schema_revision: SCHEMA_REVISION,
            target: DemandTargetV1 {
                scope: scope.clone(),
                location_code: 2840,
                language_code: "en".into(),
                search_partners: false,
                period: DemandPeriodV1 {
                    from: DemandMonthV1 {
                        year: 2025,
                        month: 1,
                    },
                    through: DemandMonthV1 {
                        year: 2025,
                        month: 12,
                    },
                },
                max_cost_usd_micros: 100_000,
                mode: demand::DemandModeV1::Standard,
            },
            seed_keywords: vec!["kitchen".into()],
        };
        let invocation = owner_invocation_for::<DiscoverKeywordIdeasV1>(&input, &scope, "input");
        assert!(DemandTaskRequest::from_invocation(&invocation).is_ok());
        assert!(verify_dataforseo_owner_invocation(&invocation).is_err());
        let contract = DiscoverKeywordIdeasV1::contract();
        let hash = contract.fingerprint().unwrap();
        let request = OwnerValidationRequestV1 {
            schema_revision: 1,
            parent: invocation.parent.clone(),
            plan_hash: invocation.checked_dispatch.plan_hash.clone(),
            scope: scope.clone(),
            instance: invocation.checked_dispatch.instance.clone(),
            operation: contract.reference,
            owner: contract.owner,
            contract_hash: hash,
            command_bytes: invocation.command_bytes.clone(),
            input_schemas: contract.inputs,
            external_inputs: BTreeMap::from([(
                PortId::from("input"),
                invocation.bound_inputs[&PortId::from("input")]
                    .artifact
                    .clone(),
            )]),
            produced_input_ports: BTreeSet::new(),
        };
        validate_demand_owner_request(&request)
            .unwrap()
            .verify_success(&request)
            .unwrap();
        let mut foreign = request;
        foreign.operation = QueryKeywordMetricsV1::contract().reference;
        assert!(validate_demand_owner_request(&foreign).is_err());
        let mut forged = invocation;
        forged.command_bytes.push(0);
        assert!(DemandTaskRequest::from_invocation(&forged).is_err());
    }

    #[test]
    fn owner_rejects_forged_tenant_and_produced_query() {
        let mut foreign = owner_invocation();
        foreign.checked_dispatch.scope.tenant_id = "foreign".into();
        assert!(verify_dataforseo_owner_invocation(&foreign).is_err());
        let mut produced = owner_invocation();
        produced
            .bound_inputs
            .get_mut(&PortId(INPUT_PORT.to_owned()))
            .unwrap()
            .source = ArtifactBinding::Produced {
            artifact: ArtifactId::from("fixture-query"),
            producer: OperationInstanceId::from("model-producer"),
            port: PortId::from("suggestion"),
        };
        assert!(verify_dataforseo_owner_invocation(&produced).is_err());
    }

    #[test]
    fn stub_result_cannot_claim_paid_cost_or_real_source_status() {
        let request = valid_input();
        let mut output = DataForSeoGoogleOrganicSearchOutputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            target: request.target,
            source_status: DataForSeoSourceStatusV1::StubFixtureOnly,
            provider_task_id: "stub-serp-0".into(),
            provider_response_hash: "b".repeat(64),
            input_hash: blake3::hash(&serde_json::to_vec(&request).unwrap())
                .to_hex()
                .to_string(),
            provider_reported_cost_usd_micros: Some(0),
            organic_results: vec![],
        };
        assert!(validate_discovery_shape_only(&output, &request).is_ok());
        output.provider_reported_cost_usd_micros = Some(42);
        assert!(validate_discovery_shape_only(&output, &request).is_err());
        output.provider_reported_cost_usd_micros = Some(0);
        output.organic_results.push(DataForSeoOrganicHitV1 {
            rank: 1,
            title: "not-a-source".into(),
            source_url: "https://example.com/".into(),
            domain_norm: "example.com".into(),
            snippet: "fake".into(),
        });
        assert!(validate_discovery_shape_only(&output, &request).is_ok());
        // The source status remains offline_fixture_only despite typed hits.
        assert_eq!(
            output.source_status,
            DataForSeoSourceStatusV1::StubFixtureOnly
        );
    }

    #[test]
    fn paid_operation_contract_is_versioned_and_not_retryable_by_default() {
        let contract = DataForSeoGoogleOrganicSearchV2::contract();
        assert_eq!(contract.reference.id.as_str(), OPERATION_ID);
        assert_eq!(contract.reference.revision, 2);
        assert_eq!(contract.owner.as_str(), OWNER_ID);
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        assert_eq!(
            contract.effects,
            BTreeSet::from([EffectId(PAID_EFFECT_ID.into())])
        );
        assert_eq!(contract.inputs.len(), 1);
        assert_eq!(contract.outputs.len(), 1);
        assert_eq!(contract.inputs[&PortId(INPUT_PORT.into())].revision, 2);
        assert_eq!(contract.outputs[&PortId(OUTPUT_PORT.into())].revision, 2);
        assert_eq!(contract.fingerprint().unwrap().as_str().len(), 64);
    }

    #[test]
    fn native_owner_v3_schema_attests_the_actual_query_result_and_failure() {
        let contract = DataForSeoGoogleOrganicSearchV2::contract();
        let pinned = dataforseo_owner_schema_v3().unwrap();
        pinned.validate(&contract).unwrap();
        let input: serde_json::Value =
            serde_json::from_slice(&pinned.schema.inputs[&INPUT_PORT.into()].descriptor_bytes)
                .unwrap();
        assert_eq!(input["type"], "object");
        assert_eq!(input["additionalProperties"], false);
        assert!(input["properties"]["scope"].is_object());
        let fields = &input["properties"];
        assert_eq!(fields["schema_revision"]["const"], SERP_SCHEMA_REVISION);
        assert_eq!(fields["keyword"]["maxLength"], MAX_SERP_KEYWORD_CHARS);
        assert_eq!(fields["depth"]["maximum"].as_f64(), Some(100.0));
        assert_eq!(fields["max_cost_usd_micros"]["minimum"].as_f64(), Some(1.0));
        assert_eq!(
            fields["max_cost_usd_micros"]["maximum"].as_f64(),
            Some(MAX_REQUEST_COST_USD_MICROS as f64)
        );
        let error = DataForSeoContractError::Paid(DataForSeoPaidFailureV1::BudgetDenied);
        assert_eq!(
            serde_json::to_value(error).unwrap(),
            serde_json::json!({"paid": "budget_denied"})
        );
        assert_eq!(error.to_string(), "dataforseo.paid.budget_denied");
        assert_eq!(
            serde_json::from_value::<DataForSeoContractError>(serde_json::to_value(error).unwrap())
                .unwrap(),
            error
        );
    }

    #[test]
    fn snapshot_persist_uses_exact_discovery_type_and_denies_fixture() {
        let request = valid_input();
        let contract = PersistSerpSnapshotV2::contract();
        assert_eq!(
            contract.inputs[&"discovery".into()],
            DataForSeoGoogleOrganicSearchV2::contract().outputs[&OUTPUT_PORT.into()]
        );
        assert_eq!(contract.owner.as_str(), "postgres_store");
        assert_eq!(
            contract.effects,
            BTreeSet::from([EffectId::from(SERP_PERSIST_EFFECT_V2)])
        );
        assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
        let mut discovery = DataForSeoGoogleOrganicSearchOutputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            target: request.target,
            source_status: DataForSeoSourceStatusV1::SerpDiscoveryOnly,
            provider_task_id: "paid-task-1".into(),
            provider_response_hash: "a".repeat(64),
            input_hash: validate_parameters_only(&request, &request.scope)
                .unwrap()
                .parameter_hash,
            provider_reported_cost_usd_micros: Some(50_000),
            organic_results: Vec::new(),
        };
        assert!(validate_serp_snapshot_discovery(&discovery, &request).is_ok());
        discovery.input_hash = "b".repeat(64);
        assert_eq!(
            validate_serp_snapshot_discovery(&discovery, &request),
            Err(SerpPersistFailureV2::InvalidDiscovery)
        );
        discovery.source_status = DataForSeoSourceStatusV1::StubFixtureOnly;
        assert_eq!(
            validate_serp_snapshot_discovery(&discovery, &request),
            Err(SerpPersistFailureV2::FixtureDenied)
        );
    }

    #[test]
    fn typed_parameters_have_pending_status_and_no_source_or_execution_claim() {
        let input = valid_input();
        let checked = validate_parameters_only(&input, &input.scope).unwrap();
        assert_eq!(checked.status, "pending_owner_admission");
        assert_eq!(checked.owner_admission, "not_issued");
        assert_eq!(checked.source_authentication, "not_checked");
        assert_eq!(checked.execution, "not_started");
        assert_eq!(checked.parameter_hash.len(), 64);
        let same = validate_parameters_only(&input, &input.scope).unwrap();
        assert_eq!(checked.parameter_hash, same.parameter_hash);
        let mut changed = input.clone();
        changed.max_cost_usd_micros += 1;
        assert_ne!(
            checked.parameter_hash,
            validate_parameters_only(&changed, &input.scope)
                .unwrap()
                .parameter_hash
        );
        // The preview is intentionally safe to show; the query is not.
        let rendered = serde_json::to_string(&checked).unwrap();
        assert!(!rendered.contains("kitchen installation"));
    }

    #[test]
    fn rejects_wrong_tenant_run_revision_keyword_locale_and_paid_budget() {
        let baseline = valid_input();
        let scope = baseline.scope.clone();
        let check = |change: fn(&mut DataForSeoGoogleOrganicSearchInputV2)| {
            let mut input = baseline.clone();
            change(&mut input);
            assert!(validate_parameters_only(&input, &scope).is_err());
        };
        check(|input| input.schema_revision = 1);
        check(|input| input.schema_revision = 3);
        check(|input| input.scope.tenant_id = "other-tenant".into());
        check(|input| input.scope.tenant_id = " tenant-a".into());
        check(|input| input.scope.run_id = "arbitrary-client-string".into());
        check(|input| input.keyword.clear());
        check(|input| input.keyword = "malformed\nkeyword".into());
        check(|input| input.keyword = " leading-space".into());
        check(|input| input.keyword = "x".repeat(701));
        check(|input| input.language_code = "EN".into());
        check(|input| input.language_code = "en_uk".into());
        check(|input| input.location_code = -1);
        check(|input| input.depth = 0);
        check(|input| input.depth = 101);
        check(|input| input.max_cost_usd_micros = 0);
        check(|input| input.max_cost_usd_micros = MAX_REQUEST_COST_USD_MICROS + 1);
    }

    #[test]
    fn discovery_result_is_bounded_and_never_promoted_to_verified_page_fact() {
        let input = valid_input();
        let input_hash = validate_parameters_only(&input, &input.scope)
            .unwrap()
            .parameter_hash;
        let valid = DataForSeoGoogleOrganicSearchOutputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            target: input.target,
            source_status: DataForSeoSourceStatusV1::SerpDiscoveryOnly,
            provider_task_id: "provider-task-1".into(),
            provider_response_hash: "a".repeat(64),
            input_hash,
            provider_reported_cost_usd_micros: Some(50_000),
            organic_results: vec![DataForSeoOrganicHitV1 {
                rank: 1,
                title: "Sample customer review".into(),
                source_url: "https://example.com/reviews/1".into(),
                domain_norm: "example.com".into(),
                snippet: "A search snippet, not a verified consumer observation".into(),
            }],
        };
        validate_discovery_shape_only(&valid, &input).unwrap();
        let mut forged = valid.clone();
        forged.provider_response_hash = "unverified".into();
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
        forged = valid.clone();
        forged.organic_results[0].rank = 0;
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
        forged = valid.clone();
        forged.organic_results[0].source_url = "http://127.0.0.1/".into();
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
        for malicious_source in [
            "https://attacker:password@example.com/reviews/1",
            "https://example.com/reviews/1#not-canonical",
            "https://example.com.evil.test/reviews/1",
            "https:///no-authority",
        ] {
            forged = valid.clone();
            forged.organic_results[0].source_url = malicious_source.into();
            assert!(
                validate_discovery_shape_only(&forged, &input).is_err(),
                "URL/domain binding must reject {malicious_source}"
            );
        }
        forged = valid.clone();
        forged.organic_results[0].domain_norm = "forged-other-source.test".into();
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
        forged = valid.clone();
        forged
            .organic_results
            .push(forged.organic_results[0].clone());
        assert!(
            validate_discovery_shape_only(&forged, &input).is_err(),
            "duplicate organic ranks must be rejected at the typed output boundary"
        );
        forged = valid.clone();
        forged.provider_reported_cost_usd_micros = None;
        assert!(
            validate_discovery_shape_only(&forged, &input).is_err(),
            "missing provider cost must never be interpreted as a free real paid task"
        );
        forged = valid.clone();
        forged.provider_reported_cost_usd_micros = Some(input.max_cost_usd_micros + 1);
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
        forged = valid;
        forged.organic_results[0].snippet = "x".repeat(MAX_DISCOVERY_OUTPUT_BYTES);
        assert!(validate_discovery_shape_only(&forged, &input).is_err());
    }
}

#[cfg(test)]
mod serp_target_wire_tests {
    use crate::serp_target::{DesktopOs, MobileOs, SerpTarget};
    use serde_json::json;

    #[test]
    fn supported_targets_round_trip_exact_provider_values() {
        for target in [
            SerpTarget::Desktop(DesktopOs::Windows),
            SerpTarget::Desktop(DesktopOs::Macos),
            SerpTarget::Mobile(MobileOs::Android),
            SerpTarget::Mobile(MobileOs::Ios),
        ] {
            let wire = json!({"device": target.device(), "os": target.os()});
            assert_eq!(serde_json::to_value(target).unwrap(), wire);
            assert_eq!(serde_json::from_value::<SerpTarget>(wire).unwrap(), target);
            assert!(target.matches_echo(Some(target.device()), Some(target.os())));
            assert!(!target.matches_echo(None, Some(target.os())));
            assert!(!target.matches_echo(Some(target.device()), None));
        }
    }

    #[test]
    fn target_has_no_implicit_default_or_invalid_pair() {
        for wire in [
            json!({}),
            json!({"device":"desktop"}),
            json!({"device":"mobile","os":"windows"}),
            json!({"device":"desktop","os":"ios"}),
            json!({"device":"tablet","os":"android"}),
            json!({"device":"mobile","os":"Android"}),
            json!({"device":"mobile","os":"android","extra":true}),
        ] {
            assert!(serde_json::from_value::<SerpTarget>(wire).is_err());
        }
    }
}

/// The two Live research codecs share the existing owner JSON boundary.
/// No provider HTTP, grant, archive, or runtime registration lives here.
/// Shared immutable paid archive identity for Demand and Research.
fn paid_archive_reference(
    admission_id: uuid::Uuid,
    dispatch_key: &str,
    raw: &[u8],
    normalized: &[u8],
    provider_response_hash: &str,
    max_raw_bytes: usize,
) -> Option<demand::DemandArchiveRefV1> {
    if admission_id.is_nil()
        || dispatch_key.len() != 64
        || !dispatch_key
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || raw.is_empty()
        || raw.len() > max_raw_bytes
        || normalized.is_empty()
        || provider_response_hash != blake3::hash(raw).to_hex().as_str()
    {
        return None;
    }
    Some(demand::DemandArchiveRefV1 {
        admission_id,
        dispatch_execution_key: dispatch_key.to_owned(),
        raw_bytes: raw.len() as u64,
        normalized_bytes: normalized.len() as u64,
        normalized_hash: blake3::hash(normalized).to_hex().to_string(),
    })
}

pub mod research_wire {
    use super::*;
    use crate::research::*;
    use operation_protocol::OwnerResultV1;

    pub const COMPETITORS_PATH: &str = "v3/dataforseo_labs/google/competitors_domain/live";
    pub const BACKLINKS_PATH: &str = "v3/backlinks/summary/live";
    pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

    /// A single sealed Live request; no arbitrary endpoint or raw request body.
    #[derive(Debug, Clone)]
    pub enum ResearchTaskRequest {
        Competitors(CompetitorDomainsRequestV1),
        Backlinks(BacklinksSummaryRequestV1),
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum ResearchOutput {
        Competitors(CompetitorDomainsEvidenceV1),
        Backlinks(BacklinksSummaryEvidenceV1),
    }

    impl ResearchOutput {
        pub fn evidence(&self) -> &ResearchEvidenceV1 {
            match self {
                Self::Competitors(output) => &output.evidence,
                Self::Backlinks(output) => &output.evidence,
            }
        }
    }

    pub fn validate_research_owner_request(
        request: &OwnerValidationRequestV1,
    ) -> Result<OwnerValidationResultV1, ResearchFailureV1> {
        let invalid = ResearchFailureV1::InvalidOwnerValidation;
        if request.operation == DiscoverCompetitorDomainsV1::contract().reference {
            let input = decode_owner_validation::<DiscoverCompetitorDomainsV1>(request, "input")
                .map_err(|_| invalid)?;
            input.validate(&request.scope)?;
        } else if request.operation == ReadBacklinksSummaryV1::contract().reference {
            let input = decode_owner_validation::<ReadBacklinksSummaryV1>(request, "input")
                .map_err(|_| invalid)?;
            input.validate(&request.scope)?;
        } else {
            return Err(invalid);
        }
        OwnerValidationResultV1::accepted(request).map_err(|_| invalid)
    }

    impl ResearchTaskRequest {
        pub fn from_invocation(invocation: &OwnerInvocationV1) -> Result<Self, ResearchFailureV1> {
            let dispatch = &invocation.checked_dispatch;
            let invalid = ResearchFailureV1::InvalidOwnerInvocation;
            if dispatch.operation == DiscoverCompetitorDomainsV1::contract().reference {
                let input =
                    decode_owner_invocation::<DiscoverCompetitorDomainsV1>(invocation, "input")
                        .map_err(|_| invalid)?;
                input.validate(&dispatch.scope)?;
                Ok(Self::Competitors(input))
            } else if dispatch.operation == ReadBacklinksSummaryV1::contract().reference {
                let input = decode_owner_invocation::<ReadBacklinksSummaryV1>(invocation, "input")
                    .map_err(|_| invalid)?;
                input.validate(&dispatch.scope)?;
                Ok(Self::Backlinks(input))
            } else {
                Err(invalid)
            }
        }

        /// Reconstruct the exact receipt solely from the immutable Live POST.
        pub fn owner_result(
            &self,
            admission_id: uuid::Uuid,
            dispatch: &str,
            raw: &[u8],
        ) -> Result<OwnerResultV1, ResearchFailureV1> {
            let output = self.decode(raw, self.scope())?;
            let (contract, payload) = match output {
                ResearchOutput::Competitors(output) => (
                    DiscoverCompetitorDomainsV1::contract(),
                    serde_json::to_vec(&competitor_archive_result(
                        &output,
                        admission_id,
                        dispatch,
                        raw,
                    )?),
                ),
                ResearchOutput::Backlinks(output) => (
                    ReadBacklinksSummaryV1::contract(),
                    serde_json::to_vec(&output),
                ),
            };
            let payload = payload.map_err(|_| ResearchFailureV1::Encoding)?;
            let port = PortId::from("output");
            Ok(OwnerResultV1 {
                dispatch_execution_key: dispatch.to_owned(),
                outputs: BTreeMap::from([(
                    port.clone(),
                    AdmittedArtifactV1 {
                        schema: contract.outputs[&port].clone(),
                        scope: self.scope().clone(),
                        provenance: format!("dataforseo:paid-research:{dispatch}"),
                        payload: payload.clone(),
                    },
                )]),
                receipt_bytes: payload,
            })
        }

        /// Recover only a candidate archive from the typed observed owner
        /// result. Verification against immutable ledger bytes is mandatory.
        pub fn competitor_archive_from_owner_result(
            &self,
            child_result: &OwnerResultV1,
        ) -> Result<crate::demand::DemandArchiveRefV1, ResearchFailureV1> {
            let Self::Competitors(input) = self else {
                return Err(ResearchFailureV1::Target);
            };
            let candidate: CompetitorDomainsResultV1 =
                serde_json::from_slice(&child_result.receipt_bytes)
                    .map_err(|_| ResearchFailureV1::Encoding)?;
            if &candidate.request != input
                || candidate.archive.admission_id.is_nil()
                || candidate.archive.dispatch_execution_key != child_result.dispatch_execution_key
            {
                return Err(ResearchFailureV1::Evidence);
            }
            Ok(candidate.archive)
        }

        /// A page is derived only after reconstructing the exact immutable
        /// SQL and server Child result. This path has no provider transport.
        pub fn verify_competitor_page(
            &self,
            child_result: &OwnerResultV1,
            page: crate::demand::DemandPageRequestV1,
            stored: crate::demand_wire::DemandStoredEvidence<'_>,
        ) -> Result<CompetitorDomainsPageV1, ResearchFailureV1> {
            let Self::Competitors(input) = self else {
                return Err(ResearchFailureV1::Target);
            };
            if !(1..=MAX_COMPETITOR_READ_PAGE_ROWS).contains(&page.limit) {
                return Err(ResearchFailureV1::Page);
            }
            let candidate: CompetitorDomainsResultV1 =
                serde_json::from_slice(&child_result.receipt_bytes)
                    .map_err(|_| ResearchFailureV1::Encoding)?;
            let (Some(raw), Some(output), Some(receipt), Some(cost)) = (
                stored.result_raw,
                stored.output_bytes,
                stored.receipt_bytes,
                stored.actual_cost,
            ) else {
                return Err(ResearchFailureV1::Evidence);
            };
            let decoded = decode_competitors(raw, input, self.scope())?;
            let result = competitor_archive_result(
                &decoded,
                candidate.archive.admission_id,
                &child_result.dispatch_execution_key,
                raw,
            )?;
            let expected = self.owner_result(
                result.archive.admission_id,
                &result.archive.dispatch_execution_key,
                raw,
            )?;
            let expected_receipt =
                serde_json::to_vec(&expected).map_err(|_| ResearchFailureV1::Encoding)?;
            if stored.post_raw != raw
                || stored.task_id != decoded.evidence.provider_task_id.to_string()
                || i64::try_from(decoded.evidence.provider_reported_cost_usd_micros).ok()
                    != Some(cost)
                || stored.post_cost != cost
                || candidate != result
                || output != expected.receipt_bytes.as_slice()
                || receipt != expected_receipt.as_slice()
                || serde_json::to_vec(child_result).map_err(|_| ResearchFailureV1::Encoding)?
                    != expected_receipt
            {
                return Err(ResearchFailureV1::Evidence);
            }
            if page.offset > result.returned_count {
                return Err(ResearchFailureV1::Page);
            }
            let end = page
                .offset
                .saturating_add(page.limit)
                .min(result.returned_count);
            Ok(CompetitorDomainsPageV1 {
                offset: page.offset,
                next_offset: (end < result.returned_count).then_some(end),
                domains: decoded.domains[page.offset as usize..end as usize].to_vec(),
                result,
            })
        }

        pub fn scope(&self) -> &RunScope {
            match self {
                Self::Competitors(input) => &input.scope,
                Self::Backlinks(input) => &input.scope,
            }
        }

        pub fn max_cost_usd_micros(&self) -> u64 {
            match self {
                Self::Competitors(input) => input.max_cost_usd_micros,
                Self::Backlinks(input) => input.max_cost_usd_micros,
            }
        }

        pub fn post_path(&self) -> &'static str {
            match self {
                Self::Competitors(_) => COMPETITORS_PATH,
                Self::Backlinks(_) => BACKLINKS_PATH,
            }
        }

        /// The ceiling comes from operator-owned verified endpoint pricing,
        /// not the caller's spend cap or any previous receipt.
        pub fn prepare(&self, scope: &RunScope, quote: u64) -> Result<Vec<u8>, ResearchFailureV1> {
            if quote == 0 || quote > self.max_cost_usd_micros() {
                return Err(ResearchFailureV1::Budget);
            }
            match self {
                Self::Competitors(input) => competitors_post_bytes(input, scope),
                Self::Backlinks(input) => backlinks_post_bytes(input, scope),
            }
        }

        pub fn decode(
            &self,
            bytes: &[u8],
            scope: &RunScope,
        ) -> Result<ResearchOutput, ResearchFailureV1> {
            match self {
                Self::Competitors(input) => {
                    decode_competitors(bytes, input, scope).map(ResearchOutput::Competitors)
                }
                Self::Backlinks(input) => {
                    decode_backlinks(bytes, input, scope).map(ResearchOutput::Backlinks)
                }
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct CompetitorQuery {
        target: String,
        location_code: i64,
        language_code: String,
        item_types: Vec<CompetitorItemTypeV1>,
        limit: u32,
        offset: u32,
        max_rank_group: u32,
        exclude_top_domains: bool,
        include_clickstream_data: bool,
        tag: String,
    }

    impl From<&CompetitorDomainsRequestV1> for CompetitorQuery {
        fn from(input: &CompetitorDomainsRequestV1) -> Self {
            Self {
                target: input.domain.clone(),
                location_code: input.location_code,
                language_code: input.language_code.clone(),
                item_types: input.item_types.clone(),
                limit: input.limit,
                offset: input.offset,
                max_rank_group: input.max_rank_group,
                exclude_top_domains: input.exclude_top_domains,
                include_clickstream_data: false,
                tag: input.scope.run_id.clone(),
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct BacklinksQuery {
        target: String,
        include_subdomains: bool,
        include_indirect_links: bool,
        exclude_internal_backlinks: bool,
        backlinks_status_type: BacklinkStatusV1,
        rank_scale: BacklinkRankScaleV1,
        tag: String,
    }

    impl From<&BacklinksSummaryRequestV1> for BacklinksQuery {
        fn from(input: &BacklinksSummaryRequestV1) -> Self {
            Self {
                target: input.target.provider_value().to_owned(),
                include_subdomains: input.include_subdomains,
                include_indirect_links: input.include_indirect_links,
                exclude_internal_backlinks: input.exclude_internal_backlinks,
                backlinks_status_type: input.status,
                rank_scale: input.rank_scale,
                tag: input.scope.run_id.clone(),
            }
        }
    }

    pub fn competitors_post_bytes(
        input: &CompetitorDomainsRequestV1,
        scope: &RunScope,
    ) -> Result<Vec<u8>, ResearchFailureV1> {
        input.validate(scope)?;
        serde_json::to_vec(&[CompetitorQuery::from(input)]).map_err(|_| ResearchFailureV1::Encoding)
    }

    pub fn backlinks_post_bytes(
        input: &BacklinksSummaryRequestV1,
        scope: &RunScope,
    ) -> Result<Vec<u8>, ResearchFailureV1> {
        input.validate(scope)?;
        serde_json::to_vec(&[BacklinksQuery::from(input)]).map_err(|_| ResearchFailureV1::Encoding)
    }

    #[derive(Deserialize)]
    struct Envelope<Q, R> {
        status_code: u32,
        tasks: Vec<Task<Q, R>>,
    }

    #[derive(Deserialize)]
    struct Task<Q, R> {
        id: uuid::Uuid,
        status_code: u32,
        cost: serde_json::Number,
        result_count: u32,
        path: Vec<String>,
        data: Q,
        result: Vec<R>,
    }

    fn read_one<Q, R, I>(
        bytes: &[u8],
        path: &str,
        expected: Q,
        input: &I,
        cap: u64,
    ) -> Result<(ResearchEvidenceV1, R), ResearchFailureV1>
    where
        Q: serde::de::DeserializeOwned + PartialEq,
        R: serde::de::DeserializeOwned,
        I: Serialize,
    {
        let invalid = ResearchFailureV1::Evidence;
        if bytes.is_empty() || bytes.len() > MAX_RESPONSE_BYTES {
            return Err(invalid);
        }
        let mut envelope: Envelope<Q, R> = serde_json::from_slice(bytes).map_err(|_| invalid)?;
        if envelope.status_code != 20000 || envelope.tasks.len() != 1 {
            return Err(invalid);
        }
        let mut task = envelope.tasks.pop().ok_or(invalid)?;
        let cost = money::usd_micros(&task.cost.to_string()).ok_or(invalid)?;
        if task.status_code != 20000
            || task.id.is_nil()
            || cost > cap
            || task.result_count != 1
            || task.result.len() != 1
            || !task.path.iter().map(String::as_str).eq(path.split('/'))
            || task.data != expected
        {
            return Err(invalid);
        }
        let input_bytes = serde_json::to_vec(input).map_err(|_| ResearchFailureV1::Encoding)?;
        Ok((
            ResearchEvidenceV1 {
                provider_task_id: task.id,
                input_hash: blake3::hash(&input_bytes).to_hex().to_string(),
                provider_response_hash: blake3::hash(bytes).to_hex().to_string(),
                provider_reported_cost_usd_micros: cost,
            },
            task.result.pop().ok_or(invalid)?,
        ))
    }

    #[derive(Deserialize)]
    struct CompetitorReport {
        se_type: String,
        target: String,
        location_code: i64,
        language_code: String,
        total_count: u64,
        items_count: u32,
        items: Option<Vec<CompetitorRow>>,
    }

    #[derive(Deserialize)]
    struct CompetitorRow {
        se_type: String,
        domain: String,
        intersections: u64,
        avg_position: Option<f64>,
        full_domain_metrics: Option<Exposure>,
        metrics: Option<Exposure>,
    }

    #[derive(Deserialize)]
    struct Exposure {
        organic: Option<ExposureMetric>,
        paid: Option<ExposureMetric>,
        featured_snippet: Option<ExposureMetric>,
        local_pack: Option<ExposureMetric>,
    }

    #[derive(Deserialize)]
    struct ExposureMetric {
        count: Option<u64>,
        etv: Option<f64>,
    }

    fn exposure(
        metric: Option<ExposureMetric>,
    ) -> Result<Option<SearchExposureV1>, ResearchFailureV1> {
        metric
            .map(|metric| {
                if metric
                    .etv
                    .is_some_and(|value| !value.is_finite() || value < 0.0)
                {
                    return Err(ResearchFailureV1::Evidence);
                }
                Ok(SearchExposureV1 {
                    keyword_count: metric.count,
                    estimated_traffic_volume: metric.etv,
                })
            })
            .transpose()
    }

    fn metrics(value: Option<Exposure>) -> Result<Option<CompetitorMetricsV1>, ResearchFailureV1> {
        value
            .map(|value| {
                Ok(CompetitorMetricsV1 {
                    organic: exposure(value.organic)?,
                    paid: exposure(value.paid)?,
                    featured_snippet: exposure(value.featured_snippet)?,
                    local_pack: exposure(value.local_pack)?,
                })
            })
            .transpose()
    }

    fn competitor_archive_result(
        output: &CompetitorDomainsEvidenceV1,
        admission_id: uuid::Uuid,
        dispatch: &str,
        raw: &[u8],
    ) -> Result<CompetitorDomainsResultV1, ResearchFailureV1> {
        let normalized = serde_json::to_vec(output).map_err(|_| ResearchFailureV1::Encoding)?;
        let archive = paid_archive_reference(
            admission_id,
            dispatch,
            raw,
            &normalized,
            &output.evidence.provider_response_hash,
            MAX_RESPONSE_BYTES,
        )
        .ok_or(ResearchFailureV1::Evidence)?;
        Ok(CompetitorDomainsResultV1 {
            request: output.request.clone(),
            evidence: output.evidence.clone(),
            total_count: output.total_count,
            returned_count: output.domains.len() as u32,
            archive,
        })
    }

    pub fn decode_competitors(
        bytes: &[u8],
        input: &CompetitorDomainsRequestV1,
        scope: &RunScope,
    ) -> Result<CompetitorDomainsEvidenceV1, ResearchFailureV1> {
        input.validate(scope)?;
        let (evidence, report): (_, CompetitorReport) = read_one(
            bytes,
            COMPETITORS_PATH,
            CompetitorQuery::from(input),
            input,
            input.max_cost_usd_micros,
        )?;
        let invalid = ResearchFailureV1::Evidence;
        let rows = report.items.unwrap_or_default();
        if report.se_type != "google"
            || report.target != input.domain
            || report.location_code != input.location_code
            || report.language_code != input.language_code
            || rows.len() != report.items_count as usize
            || report.items_count > input.limit
            || u64::from(report.items_count)
                > report.total_count.saturating_sub(u64::from(input.offset))
        {
            return Err(invalid);
        }
        let mut seen = BTreeSet::new();
        let mut domains = Vec::with_capacity(rows.len());
        for row in rows {
            if row.se_type != "google"
                || !valid_domain(&row.domain)
                || !seen.insert(row.domain.clone())
                || row
                    .avg_position
                    .is_some_and(|value| !value.is_finite() || !(1.0..=100.0).contains(&value))
            {
                return Err(invalid);
            }
            domains.push(CompetitorDomainV1 {
                domain: row.domain,
                intersecting_keywords: row.intersections,
                average_intersection_position: row.avg_position,
                full_domain_metrics: metrics(row.full_domain_metrics)?,
                intersection_metrics: metrics(row.metrics)?,
            });
        }
        Ok(CompetitorDomainsEvidenceV1 {
            request: input.clone(),
            evidence,
            total_count: report.total_count,
            domains,
        })
    }

    #[derive(Deserialize)]
    struct BacklinksReport {
        target: String,
        rank: Option<u16>,
        backlinks: Option<u64>,
        referring_domains: Option<u64>,
        referring_main_domains: Option<u64>,
        referring_pages: Option<u64>,
        broken_backlinks: Option<u64>,
        broken_pages: Option<u64>,
        backlinks_spam_score: Option<u8>,
    }

    pub fn decode_backlinks(
        bytes: &[u8],
        input: &BacklinksSummaryRequestV1,
        scope: &RunScope,
    ) -> Result<BacklinksSummaryEvidenceV1, ResearchFailureV1> {
        input.validate(scope)?;
        let (evidence, report): (_, BacklinksReport) = read_one(
            bytes,
            BACKLINKS_PATH,
            BacklinksQuery::from(input),
            input,
            input.max_cost_usd_micros,
        )?;
        if report.target != input.target.provider_value()
            || report
                .rank
                .is_some_and(|rank| rank > input.rank_scale.maximum())
            || report.backlinks_spam_score.is_some_and(|score| score > 100)
        {
            return Err(ResearchFailureV1::Evidence);
        }
        Ok(BacklinksSummaryEvidenceV1 {
            request: input.clone(),
            evidence,
            rank: report.rank,
            backlinks: report.backlinks,
            referring_domains: report.referring_domains,
            referring_main_domains: report.referring_main_domains,
            referring_pages: report.referring_pages,
            broken_backlinks: report.broken_backlinks,
            broken_pages: report.broken_pages,
            backlinks_spam_score: report.backlinks_spam_score,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::{json, Value};

        fn scope() -> RunScope {
            RunScope {
                tenant_id: "tenant-a".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            }
        }

        fn competitors() -> CompetitorDomainsRequestV1 {
            CompetitorDomainsRequestV1 {
                schema_revision: SCHEMA_REVISION,
                scope: scope(),
                domain: "example.com".into(),
                location_code: 2840,
                language_code: "en".into(),
                item_types: vec![CompetitorItemTypeV1::Organic, CompetitorItemTypeV1::Paid],
                limit: 10,
                offset: 0,
                max_rank_group: 100,
                exclude_top_domains: false,
                max_cost_usd_micros: 100_000,
            }
        }

        fn backlinks() -> BacklinksSummaryRequestV1 {
            BacklinksSummaryRequestV1 {
                schema_revision: SCHEMA_REVISION,
                scope: scope(),
                target: BacklinkTargetV1::Page("https://example.com/page".into()),
                include_subdomains: false,
                include_indirect_links: true,
                exclude_internal_backlinks: true,
                status: BacklinkStatusV1::Live,
                rank_scale: BacklinkRankScaleV1::OneHundred,
                max_cost_usd_micros: 100_000,
            }
        }

        fn response(path: &str, request: &[u8], report: Value) -> Value {
            let post: Vec<Value> = serde_json::from_slice(request).unwrap();
            json!({
                "status_code": 20000,
                "tasks": [{
                    "id": "123e4567-e89b-42d3-a456-426614174001",
                    "status_code": 20000,
                    "cost": 0.02,
                    "result_count": 1,
                    "path": path.split('/').collect::<Vec<_>>(),
                    "data": post[0],
                    "result": [report]
                }]
            })
        }

        #[test]
        fn research_live_codecs_bind_exact_request() {
            let input = competitors();
            let request = ResearchTaskRequest::Competitors(input.clone());
            assert!(request.prepare(&scope(), 0).is_err());
            assert!(request.prepare(&scope(), 100_001).is_err());
            let post = request.prepare(&scope(), 100_000).unwrap();
            assert_eq!(request.post_path(), COMPETITORS_PATH);
            assert_eq!(
                DiscoverCompetitorDomainsV1::contract().idempotency,
                IdempotencyPolicy::AtMostOnce
            );
            competitor_domains_schema_v3().unwrap();
            backlinks_summary_schema_v3().unwrap();
            let mut raw = response(
                COMPETITORS_PATH,
                &post,
                json!({
                    "se_type": "google",
                    "target": "example.com",
                    "location_code": 2840,
                    "language_code": "en",
                    "total_count": 2,
                    "items_count": 1,
                    "items": [{
                        "se_type": "google",
                        "domain": "other.example",
                        "intersections": 12,
                        "avg_position": 4.5,
                        "full_domain_metrics": {
                            "organic": {"count": 42, "etv": 15.5},
                            "paid": null
                        },
                        "metrics": {
                            "organic": {"count": 12, "etv": 2.5},
                            "featured_snippet": {"count": 3, "etv": 1.0}
                        }
                    }]
                }),
            );
            let bytes = serde_json::to_vec(&raw).unwrap();
            let decoded = decode_competitors(&bytes, &input, &scope()).unwrap();
            let admission = uuid::Uuid::from_u128(1);
            let dispatch = "a".repeat(64);
            let receipt = request.owner_result(admission, &dispatch, &bytes).unwrap();
            let repeated = request.owner_result(admission, &dispatch, &bytes).unwrap();
            assert_eq!(
                serde_json::to_vec(&receipt).unwrap(),
                serde_json::to_vec(&repeated).unwrap()
            );
            let payload = &receipt.outputs[&PortId::from("output")];
            assert_eq!(payload.scope, scope());
            assert_eq!(payload.payload, receipt.receipt_bytes);
            assert_eq!(decoded.total_count, 2);
            assert_eq!(decoded.domains[0].intersecting_keywords, 12);
            assert_eq!(decoded.domains[0].average_intersection_position, Some(4.5));
            let full = decoded.domains[0].full_domain_metrics.as_ref().unwrap();
            let overlap = decoded.domains[0].intersection_metrics.as_ref().unwrap();
            assert_eq!(full.organic.as_ref().unwrap().keyword_count, Some(42));
            assert_eq!(full.paid, None);
            assert_eq!(overlap.organic.as_ref().unwrap().keyword_count, Some(12));
            assert_eq!(
                overlap.featured_snippet.as_ref().unwrap().keyword_count,
                Some(3)
            );
            assert_eq!(decoded.evidence.provider_reported_cost_usd_micros, 20_000);
            assert_eq!(
                decoded.evidence.provider_response_hash,
                blake3::hash(&bytes).to_hex().to_string()
            );
            for (field, value) in [
                ("location_code", json!(1)),
                ("limit", json!(11)),
                ("tag", json!("foreign")),
                ("item_types", json!(["paid", "organic"])),
            ] {
                let mut forged = raw.clone();
                forged["tasks"][0]["data"][field] = value;
                assert!(decode_competitors(
                    &serde_json::to_vec(&forged).unwrap(),
                    &input,
                    &scope()
                )
                .is_err());
            }
            raw["tasks"][0]["result"][0]["items_count"] = json!(2);
            assert!(
                decode_competitors(&serde_json::to_vec(&raw).unwrap(), &input, &scope()).is_err()
            );
        }

        #[test]
        fn full_competitor_archive_is_small_and_pages_are_exact() {
            let mut input = competitors();
            input.limit = 1000;
            let request = ResearchTaskRequest::Competitors(input.clone());
            let post = request.prepare(&scope(), 100_000).unwrap();
            let rows = (0..1000)
                .map(|index| {
                    let metrics = json!({
                        "organic": {"count": 42, "etv": 15.5},
                        "paid": {"count": 18, "etv": 3.5},
                        "featured_snippet": {"count": 3, "etv": 1.0},
                        "local_pack": {"count": 2, "etv": 0.5}
                    });
                    json!({
                        "se_type": "google",
                        "domain": format!("d{index:04}.{}.{}.example", "a".repeat(63), "b".repeat(63)),
                        "intersections": 12,
                        "avg_position": 4.5,
                        "full_domain_metrics": metrics.clone(),
                        "metrics": metrics
                    })
                })
                .collect::<Vec<_>>();
            let raw = serde_json::to_vec(&response(
                COMPETITORS_PATH,
                &post,
                json!({
                    "se_type": "google",
                    "target": "example.com",
                    "location_code": 2840,
                    "language_code": "en",
                    "total_count": 1100,
                    "items_count": 1000,
                    "items": rows
                }),
            ))
            .unwrap();
            let admission = uuid::Uuid::from_u128(2);
            let dispatch = "b".repeat(64);
            let full = decode_competitors(&raw, &input, &scope()).unwrap();
            assert_eq!(full.domains.len(), 1000);
            let full_bytes = serde_json::to_vec(&full).unwrap();
            assert!(full_bytes.len() > 524288);
            let result = request.owner_result(admission, &dispatch, &raw).unwrap();
            let receipt = serde_json::to_vec(&result).unwrap();
            assert!(receipt.len() < 32768);
            let summary: CompetitorDomainsResultV1 =
                serde_json::from_slice(&result.receipt_bytes).unwrap();
            assert_eq!(summary.total_count, 1100);
            assert_eq!(summary.returned_count, 1000);
            assert_eq!(summary.archive.admission_id, admission);
            assert_eq!(summary.archive.normalized_bytes, full_bytes.len() as u64);
            let stored = || crate::demand_wire::DemandStoredEvidence {
                task_id: "123e4567-e89b-42d3-a456-426614174001",
                post_raw: &raw,
                post_cost: 20_000,
                result_raw: Some(&raw),
                output_bytes: Some(&result.receipt_bytes),
                receipt_bytes: Some(&receipt),
                actual_cost: Some(20_000),
            };
            let mut all = Vec::new();
            for offset in (0..1000).step_by(100) {
                let page = request
                    .verify_competitor_page(
                        &result,
                        crate::demand::DemandPageRequestV1 { offset, limit: 100 },
                        stored(),
                    )
                    .unwrap();
                assert_eq!(page.result, summary);
                assert_eq!(page.offset, offset);
                assert_eq!(page.next_offset, (offset < 900).then_some(offset + 100));
                all.extend(page.domains);
            }
            assert_eq!(all, full.domains);
            let selection = crate::demand::DemandPageRequestV1 {
                offset: 0,
                limit: 1,
            };
            let mut forged = stored();
            forged.actual_cost = Some(20_001);
            assert!(request
                .verify_competitor_page(&result, selection, forged)
                .is_err());
            let mut forged = stored();
            forged.receipt_bytes = Some(b"{}");
            assert!(request
                .verify_competitor_page(&result, selection, forged)
                .is_err());
            assert!(request
                .verify_competitor_page(
                    &result,
                    crate::demand::DemandPageRequestV1 {
                        offset: 1001,
                        limit: 1
                    },
                    stored(),
                )
                .is_err());
        }

        #[test]
        fn backlink_missing_data_is_not_zero_and_budget_is_fenced() {
            let input = backlinks();
            let post = backlinks_post_bytes(&input, &scope()).unwrap();
            let raw = response(
                BACKLINKS_PATH,
                &post,
                json!({
                    "target": "https://example.com/page",
                    "rank": 70,
                    "backlinks": 0,
                    "referring_domains": null,
                    "broken_backlinks": 0
                }),
            );
            let decoded =
                decode_backlinks(&serde_json::to_vec(&raw).unwrap(), &input, &scope()).unwrap();
            assert_eq!(decoded.rank, Some(70));
            assert_eq!(decoded.backlinks, Some(0));
            assert_eq!(decoded.referring_domains, None);
            for (field, value) in [
                ("rank", json!(101)),
                ("backlinks_spam_score", json!(101)),
                ("target", json!("example.com")),
            ] {
                let mut forged = raw.clone();
                forged["tasks"][0]["result"][0][field] = value;
                assert!(
                    decode_backlinks(&serde_json::to_vec(&forged).unwrap(), &input, &scope())
                        .is_err()
                );
            }
            let mut over_budget = raw.clone();
            over_budget["tasks"][0]["cost"] = json!(0.11);
            assert!(
                decode_backlinks(&serde_json::to_vec(&over_budget).unwrap(), &input, &scope())
                    .is_err()
            );
            let mut wrong_path = raw;
            wrong_path["tasks"][0]["path"] = json!(["v3", "backlinks", "other", "live"]);
            assert!(
                decode_backlinks(&serde_json::to_vec(&wrong_path).unwrap(), &input, &scope())
                    .is_err()
            );
        }

        #[test]
        fn invalid_scope_target_and_selection_are_rejected_before_encoding() {
            let mut input = competitors();
            let mut foreign = scope();
            foreign.tenant_id = "tenant-b".into();
            assert!(competitors_post_bytes(&input, &foreign).is_err());
            input.item_types.push(CompetitorItemTypeV1::Organic);
            assert!(competitors_post_bytes(&input, &scope()).is_err());
            input = competitors();
            input.domain = "https://example.com/".into();
            assert!(competitors_post_bytes(&input, &scope()).is_err());
            let mut input = backlinks();
            input.include_subdomains = true;
            assert!(backlinks_post_bytes(&input, &scope()).is_err());
            input = backlinks();
            input.target = BacklinkTargetV1::Page("https://user@example.com/page".into());
            assert!(backlinks_post_bytes(&input, &scope()).is_err());
            input = backlinks();
            input.max_cost_usd_micros = 0;
            assert!(backlinks_post_bytes(&input, &scope()).is_err());
        }
    }
}
