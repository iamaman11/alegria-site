use std::{cell::RefCell, collections::VecDeque, future::pending};

use serde_json::{json, Value};

use super::*;

const OP: &str = "8fc961fe4d9d4bbb81230dd843131f30";
const NAME: &str = "alegria-site-probe-8fc961fe4d9d4bbb81230dd843131f30";
const ID: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const IMAGE: &str = "sha256:abcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd";

struct Expected {
    method: Method,
    path: String,
    response: Option<Response>,
}

struct Fake {
    expected: RefCell<VecDeque<Expected>>,
}

impl Transport for Fake {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> Result<Response, Diagnostic> {
        let expected = self
            .expected
            .borrow_mut()
            .pop_front()
            .expect("unexpected Engine request");
        assert_eq!((method, path), (expected.method, expected.path.as_str()));
        if path.starts_with("/v1.56/containers/create?name=") {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({
                    "Image": IMAGE,
                    "Entrypoint": ["/hello"],
                    "Cmd": [],
                    "User": "65532:65532",
                    "NetworkDisabled": true,
                    "Labels": { (PROBE_LABEL): OP },
                    "HostConfig": {
                        "NetworkMode": "none",
                        "ReadonlyRootfs": true,
                        "CapDrop": ["ALL"],
                        "SecurityOpt": ["no-new-privileges"],
                        "PidsLimit": 32,
                        "Memory": 67108864
                    }
                })
            );
        } else {
            assert!(body.is_empty());
        }
        match expected.response {
            Some(response) => Ok(response),
            None => pending().await,
        }
    }
}

fn response(method: Method, path: impl Into<String>, status: u16, body: Value) -> Expected {
    Expected {
        method,
        path: path.into(),
        response: Some(Response {
            status,
            body: serde_json::to_vec(&body).unwrap(),
        }),
    }
}

fn version() -> Expected {
    response(
        Method::Get,
        "/version",
        200,
        json!({"Version":"29.9.3","ApiVersion":"1.57","MinAPIVersion":"1.44","Os":"linux"}),
    )
}

fn engine(expected: impl IntoIterator<Item = Expected>) -> Engine<Fake> {
    Engine::new(
        Fake {
            expected: RefCell::new(expected.into_iter().collect()),
        },
        Duration::from_secs(2),
    )
}

fn assert_consumed(engine: &Engine<Fake>) {
    assert!(engine.transport.expected.borrow().is_empty());
}

fn input(action: Action) -> ProbeInput {
    let input = ProbeInput {
        action,
        operation_id: OP.into(),
        image_id: IMAGE.into(),
        timeout_seconds: 15,
    };
    assert!(input.valid());
    input
}

fn inspect(key: &str, status: u16, body: Value) -> Expected {
    response(
        Method::Get,
        format!("/v1.56/containers/{key}/json"),
        status,
        body,
    )
}

fn container(state: &str, exit_code: i64, label: &str, error: &str) -> Value {
    json!({
        "Id":ID, "Name": format!("/{NAME}"), "Image":IMAGE,
        "State":{"Status":state,"ExitCode":exit_code,"Error":error},
        "Config":{"Labels":{(PROBE_LABEL): label}}
    })
}

fn image(config: Value) -> Expected {
    response(
        Method::Get,
        format!("/v1.56/images/{IMAGE}/json"),
        200,
        json!({"Id":IMAGE,"Os":"linux","Config":config}),
    )
}

fn create() -> Expected {
    response(
        Method::Post,
        format!("/v1.56/containers/create?name={NAME}"),
        201,
        json!({"Id":ID}),
    )
}

fn start(status: u16, body: Value) -> Expected {
    response(
        Method::Post,
        format!("/v1.56/containers/{ID}/start"),
        status,
        body,
    )
}

fn run_prelude() -> [Expected; 4] {
    [
        version(),
        inspect(NAME, 404, Value::Null),
        image(json!({"Cmd":["/hello"]})),
        create(),
    ]
}

#[tokio::test]
async fn negotiates_version_and_reports_container_counts_without_launching() {
    let engine = engine([
        version(),
        response(
            Method::Get,
            "/v1.56/info",
            200,
            json!({"Containers":12,"ContainersRunning":7}),
        ),
    ]);
    let result = engine.status().await;
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.stage, Stage::Inventory);
    assert_eq!(result.api_version.as_deref(), Some("1.56"));
    assert!(result.api_responding);
    assert!(!result.launch_verified);
    assert_eq!(result.running_containers, Some(7));
    assert_eq!(result.total_containers, Some(12));
    assert_consumed(&engine);
}

#[tokio::test]
async fn incompatible_engine_is_reported_with_api_response() {
    let engine = engine([response(
        Method::Get,
        "/version",
        200,
        json!({"Version":"29.9.3","ApiVersion":"1.60","MinAPIVersion":"1.57","Os":"linux"}),
    )]);
    let result = engine.status().await;
    assert_eq!(result.status, Status::IncompatibleEngine);
    assert!(result.api_responding);
    assert_consumed(&engine);
}

#[tokio::test]
async fn runs_isolated_probe_and_verifies_exited_zero() {
    let engine = engine(run_prelude().into_iter().chain([
        start(204, Value::Null),
        inspect(ID, 200, container("exited", 0, OP, "")),
    ]));
    let result = engine.probe(input(Action::Run)).await;
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.stage, Stage::Verify);
    assert_eq!(result.container_id.as_deref(), Some(ID));
    assert_eq!(result.container_state, Some(State::Exited));
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.next_action, NextAction::RemoveExitedProbe);
    assert_consumed(&engine);
}

#[tokio::test]
async fn ambiguous_start_times_out_in_start_and_observe_does_not_replay() {
    let mut engine = engine(run_prelude().into_iter().chain([Expected {
        method: Method::Post,
        path: format!("/v1.56/containers/{ID}/start"),
        response: None,
    }]));
    engine.deadline = Instant::now() + Duration::from_millis(20);
    let result = engine.probe(input(Action::Run)).await;
    assert_eq!(result.status, Status::UnknownEffect);
    assert_eq!(result.stage, Stage::Start);
    assert_eq!(result.diagnostic.unwrap().code, ErrorCode::Timeout);
    assert_eq!(result.container_state, Some(State::Created));
    assert_eq!(result.next_action, NextAction::Observe);
    assert_consumed(&engine);

    for action in [Action::Observe, Action::Run] {
        let engine = self::engine([
            version(),
            inspect(NAME, 200, container("created", 0, OP, "")),
        ]);
        let result = engine.probe(input(action)).await;
        assert_eq!(result.status, Status::UnknownEffect);
        assert_eq!(result.stage, Stage::Inspect);
        assert_consumed(&engine);
    }
}

#[tokio::test]
async fn distinguishes_rejected_start_and_engine_reported_runtime_failure() {
    let engine = engine(run_prelude().into_iter().chain([start(
        403,
        json!({"message":"permission denied: B:\\some-private-path"}),
    )]));
    let result = engine.probe(input(Action::Run)).await;
    assert_eq!(result.status, Status::StartFailed);
    let diagnostic = result.diagnostic.unwrap();
    assert_eq!(diagnostic.http_status, Some(403));
    assert!(matches!(
        diagnostic.engine_reason,
        Some(EngineReason::PermissionDenied)
    ));
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .contains("some-private-path"));
    assert_consumed(&engine);

    let engine = self::engine([
        version(),
        inspect(NAME, 200, container("created", 0, OP, "OCI runtime error")),
    ]);
    let result = engine.probe(input(Action::Observe)).await;
    assert_eq!(result.status, Status::StartFailed);
    assert!(matches!(
        result.diagnostic.unwrap().engine_reason,
        Some(EngineReason::RuntimeFailure)
    ));
    assert_consumed(&engine);
}

#[tokio::test]
async fn image_with_implicit_volume_is_rejected_before_create() {
    let engine = engine([
        version(),
        inspect(NAME, 404, Value::Null),
        image(json!({"Cmd":["/hello"],"Volumes":{"/data":{}}})),
    ]);
    let result = engine.probe(input(Action::Run)).await;
    assert_eq!(result.status, Status::ImageUnavailable);
    assert_eq!(result.stage, Stage::Image);
    assert_consumed(&engine);
}

#[tokio::test]
async fn removes_only_owned_exited_probe_and_verifies_absence() {
    for (state, label) in [
        ("exited", "different-owner"),
        ("running", OP),
        ("created", OP),
    ] {
        let engine = engine([
            version(),
            inspect(NAME, 200, container(state, 0, label, "")),
        ]);
        let result = engine.probe(input(Action::Remove)).await;
        assert_eq!(result.status, Status::Conflict);
        assert_consumed(&engine);
    }
    let engine = engine([
        version(),
        inspect(NAME, 200, container("exited", 1, OP, "")),
        response(
            Method::Delete,
            format!("/v1.56/containers/{ID}"),
            204,
            Value::Null,
        ),
        inspect(ID, 404, Value::Null),
    ]);
    let result = engine.probe(input(Action::Remove)).await;
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.stage, Stage::Remove);
    assert_eq!(result.container_state, Some(State::Removed));
    assert_consumed(&engine);
}

#[tokio::test]
async fn rejects_invalid_id_and_timeout_without_contacting_engine() {
    let mut malformed = input(Action::Run);
    malformed.operation_id = "00000000000000000000000000000000".into();
    let result = local_probe(malformed).await;
    assert_eq!(result.status, Status::InvalidArgument);
    assert!(result.operation_id.is_none());
    let mut malformed = input(Action::Run);
    malformed.timeout_seconds = 31;
    let result = local_probe(malformed).await;
    assert_eq!(result.status, Status::InvalidArgument);
}
