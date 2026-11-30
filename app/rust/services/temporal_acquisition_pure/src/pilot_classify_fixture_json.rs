//! Offline preparation of a single Acquisition plan for the isolated pilot.
//! The source issuer independently reads and validates the stored HTML. This
//! module prepares candidate intents and has no authority to issue a grant.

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
const MAX_ADMITTED_SOURCE_BYTES: usize = 65_536;
// Allow JSON escaping of the owner's 2 MiB maximum captured HTML size.
const MAX_CAPTURE_INPUT_BYTES: u64 = 12 * 1024 * 1024 + MAX_INPUT_BYTES;

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapturedSourceInputV1 {
    parameters: PilotFixtureParametersV1,
    source: CapturedHtmlInputV1,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapturedHtmlInputV1 {
    url: String,
    final_url: String,
    content_type: String,
    status_code: i16,
    raw_html: String,
    raw_html_bytes: i32,
    content_hash: String,
}

impl CapturedHtmlInputV1 {
    fn into_snapshot(self, page_id: i64) -> CapturedHtmlPageV1 {
        CapturedHtmlPageV1 {
            page_id,
            url: self.url,
            final_url: Some(self.final_url),
            content_type: Some(self.content_type),
            status_code: Some(self.status_code),
            raw_html: Some(self.raw_html),
            raw_html_bytes: Some(self.raw_html_bytes),
            content_hash: Some(self.content_hash),
        }
    }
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
    let snapshot = CapturedHtmlPageV1 {
        page_id: parameters.source_page_id,
        url: PILOT_SOURCE_URL.to_owned(),
        final_url: Some(PILOT_SOURCE_URL.to_owned()),
        content_type: Some("text/html".to_owned()),
        status_code: Some(200),
        raw_html: Some(PILOT_RAW_HTML.to_owned()),
        raw_html_bytes: Some(i32::try_from(PILOT_RAW_HTML.len())?),
        content_hash: Some(owner_content_hash(PILOT_RAW_HTML.as_bytes())),
    };
    let mut document = prepare(parameters, &snapshot, build_id)?;
    document["status"] = "synthetic_fixture_not_authorized_not_started".into();
    let source = document["source_snapshot"]
        .as_object_mut()
        .context("pilot snapshot is not an object")?;
    source.remove("final_url");
    source.insert("raw_html".to_owned(), PILOT_RAW_HTML.into());
    Ok(document)
}

fn prepare(
    parameters: &PilotFixtureParametersV1,
    snapshot: &CapturedHtmlPageV1,
    build_id: &str,
) -> Result<serde_json::Value> {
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
        "invalid isolated pilot context"
    );
    let identifiers = [
        &parameters.source_record_id,
        &parameters.run_id,
        &parameters.request_id,
        &parameters.authorization_event_id,
    ];
    for id in identifiers {
        checked_uuid(id)?;
    }
    ensure!(
        identifiers.into_iter().collect::<BTreeSet<_>>().len() == identifiers.len(),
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
    let transformed = classify_source_page_payload_from_pinned_html_v1(snapshot)?;
    ensure!(
        transformed.payload.len() <= MAX_ADMITTED_SOURCE_BYTES,
        "typed capture exceeds the pilot source budget"
    );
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
        max_admitted_source_bytes: MAX_ADMITTED_SOURCE_BYTES as u32,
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
        "url": &snapshot.url,
        "final_url": &snapshot.final_url,
        "content_hash": transformed.raw_content_hash,
        "raw_html_bytes": snapshot.raw_html_bytes,
        "content_type": &snapshot.content_type,
        "status_code": snapshot.status_code,
    });
    #[derive(serde::Serialize)]
    struct ExactStart<'a> {
        schema_revision: u16,
        run: &'a OperationDagRunV6,
        context_key: &'a str,
        expected: &'a SiteArchitectExpectedStartV1,
        expires_at_unix_seconds: u64,
    }
    #[derive(serde::Serialize)]
    struct PrivateStart<'a> {
        schema_revision: u16,
        request_id: &'a str,
        intent: ExactStart<'a>,
    }
    let private_start = PrivateStart {
        schema_revision: 1,
        request_id: &parameters.request_id,
        intent: ExactStart {
            schema_revision: 1,
            run: &run,
            context_key: &parameters.context_key,
            expected: &expected,
            expires_at_unix_seconds: u64::try_from(parameters.expires_at_unix_seconds)?,
        },
    };
    #[derive(serde::Serialize)]
    struct SourceIntent<'a> {
        schema_revision: u16,
        run: &'a OperationDagRunV6,
        context_key: &'a str,
        source_page_id: i64,
        expires_at_unix_seconds: i64,
    }
    #[derive(serde::Serialize)]
    struct RequestIntent<'a> {
        schema_revision: u16,
        request_id: &'a str,
        authorization_event_id: &'a str,
        run: &'a OperationDagRunV6,
        expected: &'a SiteArchitectExpectedStartV1,
        context_key: &'a str,
        expires_at_unix_seconds: i64,
    }
    let source_intent = SourceIntent {
        schema_revision: 1,
        run: &run,
        context_key: &parameters.context_key,
        source_page_id: parameters.source_page_id,
        expires_at_unix_seconds: parameters.expires_at_unix_seconds,
    };
    let request_intent = RequestIntent {
        schema_revision: 1,
        request_id: &parameters.request_id,
        authorization_event_id: &parameters.authorization_event_id,
        run: &run,
        expected: &expected,
        context_key: &parameters.context_key,
        expires_at_unix_seconds: parameters.expires_at_unix_seconds,
    };
    let source_intent_canonical_json = serde_json::to_string(&source_intent)?;
    let request_intent_canonical_json = serde_json::to_string(&request_intent)?;
    let private_start_canonical_json = serde_json::to_string(&private_start)?;
    Ok(serde_json::json!({
        "schema_revision": 1,
        "status": "captured_source_prepared_not_authorized_not_started",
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
        "source_issuer_intent": source_intent,
        "source_issuer_intent_canonical_json": source_intent_canonical_json,
        "request_issuer_intent": request_intent,
        "request_issuer_intent_canonical_json": request_intent_canonical_json,
        "private_start_intent": private_start,
        "private_start_intent_canonical_json": private_start_canonical_json,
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

pub(super) fn prepare_captured_source_from_reader(
    reader: impl Read,
    build_id: &str,
) -> Result<serde_json::Value> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_CAPTURE_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_CAPTURE_INPUT_BYTES,
        "captured source input too large"
    );
    let input: CapturedSourceInputV1 = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid captured source JSON"))?;
    let snapshot = input.source.into_snapshot(input.parameters.source_page_id);
    prepare(&input.parameters, &snapshot, build_id)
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
    fn prepares_real_snapshot_and_rejects_substituted_bytes() {
        let mut input = serde_json::json!({
            "parameters": params(),
            "source": {
                "url": "https://www.eeas.europa.eu/belarus/travel-study_en",
                "final_url": "https://www.eeas.europa.eu/belarus/travel-study_en",
                "content_type": "text/html",
                "status_code": 200,
                "raw_html": PILOT_RAW_HTML,
                "raw_html_bytes": PILOT_RAW_HTML.len(),
                "content_hash": owner_content_hash(PILOT_RAW_HTML.as_bytes()),
            }
        });
        let bytes = serde_json::to_vec(&input).unwrap();
        let doc = prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).unwrap();
        assert_eq!(
            doc["status"],
            "captured_source_prepared_not_authorized_not_started"
        );
        assert!(doc["source_snapshot"].get("raw_html").is_none());
        assert_eq!(doc["source_issuer_intent"]["source_page_id"], 42);
        assert_eq!(
            doc["source_issuer_intent"]["run"],
            doc["request_issuer_intent"]["run"]
        );
        assert_eq!(doc["run"], doc["private_start_intent"]["intent"]["run"]);
        for name in [
            "source_issuer_intent",
            "request_issuer_intent",
            "private_start_intent",
        ] {
            let canonical = doc[format!("{name}_canonical_json")].as_str().unwrap();
            assert!(canonical.starts_with(r#"{"schema_revision":1,"#));
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(canonical).unwrap(),
                doc[name]
            );
        }
        assert_eq!(doc["resource_limits"]["max_effect_dispatches"], 0);

        input["source"]["content_hash"] = "0".repeat(64).into();
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).is_err());
    }

    #[test]
    fn captured_source_rejects_invalid_capture_metadata_and_extra_fields() {
        let source = serde_json::json!({
            "parameters": params(),
            "source": {
                "url": PILOT_SOURCE_URL,
                "final_url": PILOT_SOURCE_URL,
                "content_type": "text/html",
                "status_code": 200,
                "raw_html": PILOT_RAW_HTML,
                "raw_html_bytes": PILOT_RAW_HTML.len(),
                "content_hash": owner_content_hash(PILOT_RAW_HTML.as_bytes()),
            }
        });
        for (field, value) in [
            (
                "raw_html_bytes",
                serde_json::json!(PILOT_RAW_HTML.len() + 1),
            ),
            ("content_type", serde_json::json!("application/json")),
            ("status_code", serde_json::json!(404)),
            ("final_url", serde_json::json!("file:///local-page")),
        ] {
            let mut invalid = source.clone();
            invalid["source"][field] = value;
            let bytes = serde_json::to_vec(&invalid).unwrap();
            assert!(
                prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).is_err(),
                "accepted invalid capture field {field}"
            );
        }
        let mut unexpected = source.clone();
        unexpected["source"]["unexpected"] = true.into();
        let bytes = serde_json::to_vec(&unexpected).unwrap();
        assert!(prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).is_err());

        let mut duplicate = source;
        let run_id = duplicate["parameters"]["run_id"].clone();
        duplicate["parameters"]["request_id"] = run_id;
        let bytes = serde_json::to_vec(&duplicate).unwrap();
        assert!(prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).is_err());
    }

    #[test]
    fn captured_source_rejects_raw_and_typed_payload_over_budget() {
        for html in [
            format!(
                "<html><body><main>{}</main></body></html>",
                "x".repeat(2 * 1024 * 1024)
            ),
            format!(
                "<html><body><main>{}</main></body></html>",
                "word ".repeat(15_000)
            ),
        ] {
            let input = serde_json::json!({
                "parameters": params(),
                "source": {
                    "url": PILOT_SOURCE_URL,
                    "final_url": PILOT_SOURCE_URL,
                    "content_type": "text/html",
                    "status_code": 200,
                    "raw_html_bytes": html.len(),
                    "content_hash": owner_content_hash(html.as_bytes()),
                    "raw_html": html,
                }
            });
            let bytes = serde_json::to_vec(&input).unwrap();
            assert!(
                prepare_captured_source_from_reader(bytes.as_slice(), &"a".repeat(40)).is_err()
            );
        }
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
