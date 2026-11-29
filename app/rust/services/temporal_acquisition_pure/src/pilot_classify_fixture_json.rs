//! Test-only JSON boundary for offline authoring of a *non-authorizing* one-step Acquisition
//! fixture. The fixture is pinned to synthetic .test HTML, one approved
//! operation and a zero-provider budget. No SQL, Temporal, network or grant
//! effect occurs here. Distinct real SQL principals and an independently
//! authenticated Access subject are still required before any Start.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use acquisition::operations::ClassifySourcePage;
use acquisition::trusted_source_transform_v1::{
    classify_source_page_payload_from_pinned_html_v1, CapturedHtmlPageV1,
};
use anyhow::{ensure, Context, Result};
use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_content_hash,
    preflight_unadmitted_single_operation_v2_start, AdmittedArtifactV1, ArtifactBinding,
    ExecutionPlan, ExternalArtifact, OneStepResourceLimitsV1, Operation, OperationDagRunV6,
    OperationNode, OwnerCommandWireV1, PlanHash, RunScope, SiteArchitectExpectedStartV1,
    OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
};
use serde::Deserialize;
use uuid::Uuid;

use super::trusted_owner_catalog;

const PILOT_TENANT: &str = "site-architect-pilot";
const PILOT_SOURCE_URL: &str = "https://ci-native-source.example.test/approved-directory";
const PILOT_RAW_HTML: &str = "<html><head><title>Approved directory</title></head><body><main><p>Locations and requirements</p></main></body></html>";
const MAX_INPUT_BYTES: u64 = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PilotFixtureParametersV1 {
    schema_revision: u16,
    context_key: String,
    source_page_id: i64,
    source_record_id: String,
    run_id: String,
    request_id: String,
    authorization_event_id: String,
    expires_at_unix_seconds: i64,
}

fn checked_uuid(value: &str) -> Result<()> {
    let id = Uuid::parse_str(value).context("pilot fixture requires a UUID")?;
    ensure!(
        !id.is_nil() && id.to_string() == value,
        "noncanonical pilot UUID"
    );
    Ok(())
}

fn generate(parameters: &PilotFixtureParametersV1, build_id: &str) -> Result<serde_json::Value> {
    ensure!(
        parameters.schema_revision == 1,
        "wrong pilot fixture schema"
    );
    ensure!(parameters.source_page_id > 0, "invalid captured page ID");
    ensure!(
        parameters.context_key.starts_with("sitearch-pilot-")
            && parameters.context_key.len() <= 128
            && parameters
                .context_key
                .bytes()
                .all(|byte| { byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' }),
        "pilot context is not a restricted synthetic context"
    );
    for id in [
        &parameters.source_record_id,
        &parameters.run_id,
        &parameters.request_id,
        &parameters.authorization_event_id,
    ] {
        checked_uuid(id)?;
    }
    ensure!(
        parameters.run_id != parameters.request_id
            && parameters.request_id != parameters.authorization_event_id,
        "pilot identifiers must be separate"
    );
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
    ensure!(
        parameters.expires_at_unix_seconds > now && parameters.expires_at_unix_seconds <= now + 600,
        "pilot fixture expires within ten minutes"
    );

    let routes = trusted_owner_catalog(build_id)?;
    let installed = ClassifySourcePage::contract();
    ensure!(
        routes.catalog().contract(&installed.reference).is_some(),
        "compiled pilot Acquisition contract is absent"
    );
    let raw_hash = owner_content_hash(PILOT_RAW_HTML.as_bytes());
    let transformed = classify_source_page_payload_from_pinned_html_v1(&CapturedHtmlPageV1 {
        page_id: parameters.source_page_id,
        url: PILOT_SOURCE_URL.to_owned(),
        final_url: Some(PILOT_SOURCE_URL.to_owned()),
        content_type: Some("text/html".to_owned()),
        status_code: Some(200),
        raw_html: Some(PILOT_RAW_HTML.to_owned()),
        raw_html_bytes: Some(i32::try_from(PILOT_RAW_HTML.len())?),
        content_hash: Some(raw_hash.clone()),
    })?;
    let scope = RunScope {
        tenant_id: PILOT_TENANT.to_owned(),
        run_id: parameters.run_id.clone(),
    };
    let schema = installed.inputs[&"input".into()].clone();
    let provenance = format!("source-record-v1:{}", parameters.source_record_id);
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: BTreeMap::from([(
            "source".into(),
            ExternalArtifact {
                schema: schema.clone(),
                scope: scope.clone(),
                provenance: provenance.clone(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: installed.reference.clone(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([("output".into(), "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(routes.catalog())?;
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "source".into(),
            AdmittedArtifactV1 {
                schema,
                scope,
                provenance,
                payload: transformed.payload,
            },
        )]),
        owner_commands: BTreeMap::from([(
            "one_step".into(),
            OwnerCommandWireV1 {
                operation: installed.reference.clone(),
                owner: installed.owner.clone(),
                contract_hash: installed.fingerprint()?,
                command_bytes: b"{}".to_vec(),
            },
        )]),
        pinned_routes: routes.trusted_snapshot_for([&installed.reference])?,
        plan,
    };
    routes.validate_run_routes(&run)?;
    let expected = SiteArchitectExpectedStartV1 {
        schema_revision: SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
        plan_hash: run.plan.hash.clone(),
        command_hashes: run
            .owner_commands
            .iter()
            .map(|(id, wire)| (id.clone(), owner_content_hash(&wire.command_bytes)))
            .collect(),
        source_payload_hashes: run
            .admitted
            .iter()
            .map(|(id, artifact)| (id.clone(), owner_content_hash(&artifact.payload)))
            .collect(),
    };
    preflight_unadmitted_single_operation_v2_start(&run, &routes, &expected)?;
    let limits = OneStepResourceLimitsV1 {
        max_admitted_source_bytes: 65536,
        max_effect_dispatches: 0,
        max_provider_requests: 0,
        currency_code: "USD".to_owned(),
        max_charge_minor_units: 0,
    };
    let parent_id = operation_dag_parent_workflow_id_v2(&parameters.run_id);
    // Both the separate request issuer and the PG Start operator require an
    // operator-installed canonical `contracts/routes` catalog. The string is
    // the native Rust serialization, not reconstructed JSON on Windows.
    #[derive(serde::Serialize)]
    struct OperatorCatalog {
        contracts: Vec<operation_protocol::OperationContract>,
        routes: Vec<operation_protocol::PinnedOwnerRouteV1>,
    }
    let operator_catalog_canonical_json = serde_json::to_string(&OperatorCatalog {
        contracts: vec![installed.clone()],
        routes: routes.trusted_snapshot_for([&installed.reference])?,
    })?;
    let source_snapshot = serde_json::json!({
        "source_page_id": parameters.source_page_id,
        "url": PILOT_SOURCE_URL,
        "raw_html": PILOT_RAW_HTML,
        "content_hash": raw_hash,
        "raw_html_bytes": PILOT_RAW_HTML.len(),
        "content_type": "text/html",
        "status_code": 200,
    });
    let exact_start = serde_json::json!({
        "schema_revision": 1,
        "run": &run,
        "context_key": &parameters.context_key,
        "expected": &expected,
        "expires_at_unix_seconds": u64::try_from(parameters.expires_at_unix_seconds)?,
    });
    Ok(serde_json::json!({
        "schema_revision": 1,
        "status": "synthetic_fixture_not_authorized_not_started",
        "tenant_id": PILOT_TENANT,
        "operation": &installed.reference,
        "build_id": build_id,
        "context_key": &parameters.context_key,
        "request_id": &parameters.request_id,
        "authorization_event_id": &parameters.authorization_event_id,
        "run_id": &parameters.run_id,
        "parent_workflow_id": parent_id,
        "source_record_id": &parameters.source_record_id,
        "source_snapshot": source_snapshot,
        "operator_catalog_canonical_json": operator_catalog_canonical_json,
        "resource_limits": limits,
        "run": &run,
        "expected": &expected,
        "source_issuer_intent": {
            "schema_revision": 1,
            "run": &run,
            "context_key": &parameters.context_key,
            "source_page_id": parameters.source_page_id,
            "expires_at_unix_seconds": parameters.expires_at_unix_seconds,
        },
        "request_issuer_intent": {
            "schema_revision": 1,
            "request_id": &parameters.request_id,
            "authorization_event_id": &parameters.authorization_event_id,
            "run": &run,
            "expected": &expected,
            "context_key": &parameters.context_key,
            "expires_at_unix_seconds": parameters.expires_at_unix_seconds,
        },
        "private_start_intent": {
            "schema_revision": 1,
            "request_id": &parameters.request_id,
            "intent": exact_start,
        },
    }))
}

pub(super) fn export_pilot_fixture(path: &Path, build_id: &str) -> Result<serde_json::Value> {
    let file = std::fs::File::open(path).context("pilot fixture input is not readable")?;
    export_pilot_fixture_from_reader(file, build_id)
}

pub(super) fn export_pilot_fixture_from_reader(
    reader: impl Read,
    build_id: &str,
) -> Result<serde_json::Value> {
    let mut bytes = Vec::new();
    reader.take(MAX_INPUT_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_INPUT_BYTES,
        "pilot fixture input too large"
    );
    let parameters: PilotFixtureParametersV1 = serde_json::from_slice(&bytes)?;
    generate(&parameters, build_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_fixture_is_bounded_before_json_decoding() {
        let bytes = vec![b' '; MAX_INPUT_BYTES as usize + 1];
        let error =
            export_pilot_fixture_from_reader(bytes.as_slice(), &"a".repeat(40)).unwrap_err();
        assert_eq!(error.to_string(), "pilot fixture input too large");
    }

    fn params() -> PilotFixtureParametersV1 {
        PilotFixtureParametersV1 {
            schema_revision: 1,
            context_key: "sitearch-pilot-typed-smoke".to_owned(),
            source_page_id: 42,
            source_record_id: Uuid::new_v4().to_string(),
            run_id: Uuid::new_v4().to_string(),
            request_id: Uuid::new_v4().to_string(),
            authorization_event_id: Uuid::new_v4().to_string(),
            expires_at_unix_seconds: i64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
            )
            .unwrap()
                + 300,
        }
    }

    #[test]
    fn fixture_is_native_typed_zero_effect_and_never_an_authorization() {
        let document = generate(&params(), &"a".repeat(40)).unwrap();
        assert_eq!(
            document["status"],
            "synthetic_fixture_not_authorized_not_started"
        );
        assert_eq!(
            document["operation"]["id"],
            "acquisition.classify_source_page"
        );
        assert_eq!(document["resource_limits"]["max_provider_requests"], 0);
        assert_eq!(document["resource_limits"]["max_effect_dispatches"], 0);
        assert_eq!(document["resource_limits"]["max_charge_minor_units"], 0);
        assert_eq!(
            document["run"]["plan"]["allowed_effects"],
            serde_json::json!([])
        );
        assert_eq!(document["source_snapshot"]["url"], PILOT_SOURCE_URL);
        assert_eq!(document["source_issuer_intent"]["run"], document["run"]);
        assert_eq!(document["request_issuer_intent"]["run"], document["run"]);
        assert_eq!(
            document["private_start_intent"]["intent"]["run"],
            document["run"]
        );
    }

    #[test]
    fn fixture_rejects_overbroad_or_stale_inputs_before_any_effect() {
        let mut input = params();
        input.context_key = "production".to_owned();
        assert!(generate(&input, &"a".repeat(40)).is_err());
        input = params();
        input.expires_at_unix_seconds += 3600;
        assert!(generate(&input, &"a".repeat(40)).is_err());
        input = params();
        input.source_page_id = 0;
        assert!(generate(&input, &"a".repeat(40)).is_err());
        assert!(generate(&params(), "dev").is_err());
    }
}
