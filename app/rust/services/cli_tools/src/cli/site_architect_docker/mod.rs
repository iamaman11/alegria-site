#![cfg_attr(not(windows), allow(dead_code))]

use std::time::Duration;

use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::time::{sleep, timeout_at, Instant};
use uuid::Uuid;

#[cfg(windows)]
mod named_pipe {
    use super::{Diagnostic, ErrorCode, Method, Response, Transport};
    use infrastructure::adapters::docker_named_pipe::{self, Method as PipeMethod, TransportError};

    pub(super) struct NamedPipe;

    impl Transport for NamedPipe {
        async fn request(
            &self,
            method: Method,
            path: &str,
            body: Vec<u8>,
        ) -> Result<Response, Diagnostic> {
            let method = match method {
                Method::Get => PipeMethod::Get,
                Method::Post => PipeMethod::Post,
                Method::Delete => PipeMethod::Delete,
            };
            let response = docker_named_pipe::request(method, path, body)
                .await
                .map_err(|error| {
                    let (code, os_error) = match error {
                        TransportError::Pipe(error) => {
                            let code = match error.kind() {
                                std::io::ErrorKind::NotFound => ErrorCode::PipeNotFound,
                                std::io::ErrorKind::PermissionDenied => ErrorCode::PipeAccessDenied,
                                _ => ErrorCode::PipeIo,
                            };
                            (code, error.raw_os_error())
                        }
                        TransportError::Http(os_error) => (ErrorCode::HttpTransport, os_error),
                        TransportError::ResponseTooLarge => (ErrorCode::ResponseTooLarge, None),
                    };
                    Diagnostic {
                        os_error,
                        ..Diagnostic::new(code)
                    }
                })?;
            Ok(Response {
                status: response.status,
                body: response.body,
            })
        }
    }
}

const PROBE_LABEL: &str = "io.alegria.site-architect.docker-probe";
const MIN_API: u16 = 40;
const MAX_API: u16 = 56;

pub(super) const STATUS_TOOL: &str = "site_architect_docker_status";
pub(super) const PROBE_TOOL: &str = "site_architect_docker_probe";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct StatusInput {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ProbeInput {
    action: Action,
    #[schemars(regex(pattern = "^[0-9a-f]{32}$"))]
    operation_id: String,
    #[schemars(regex(pattern = "^sha256:[0-9a-f]{64}$"))]
    image_id: String,
    #[serde(default = "probe_timeout")]
    #[schemars(range(min = 2, max = 30))]
    timeout_seconds: u8,
}

const fn probe_timeout() -> u8 {
    15
}

impl ProbeInput {
    fn valid(&self) -> bool {
        is_hex(&self.operation_id, 32)
            && Uuid::parse_str(&self.operation_id).is_ok_and(|id| !id.is_nil())
            && self
                .image_id
                .strip_prefix("sha256:")
                .is_some_and(|id| is_hex(id, 64))
            && (2..=30).contains(&self.timeout_seconds)
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Action {
    Run,
    Observe,
    Remove,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum Status {
    Ready,
    InvalidArgument,
    #[cfg_attr(windows, allow(dead_code))]
    UnsupportedHost,
    EngineUnavailable,
    IncompatibleEngine,
    ImageUnavailable,
    NotFound,
    Conflict,
    CreateFailed,
    StartFailed,
    ProbeFailed,
    RemoveFailed,
    UnknownEffect,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Stage {
    Validate,
    Engine,
    Inventory,
    Image,
    Inspect,
    Create,
    Start,
    Verify,
    Remove,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum State {
    Created,
    Running,
    Exited,
    Dead,
    Other,
    Removed,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum NextAction {
    None,
    CorrectArguments,
    #[cfg_attr(windows, allow(dead_code))]
    UseWindowsHost,
    CheckDesktopEngine,
    CheckEngineVersion,
    LoadProbeImage,
    CheckProbeIdentity,
    Observe,
    InspectDockerDiagnostics,
    RemoveExitedProbe,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ErrorCode {
    Timeout,
    PipeNotFound,
    PipeAccessDenied,
    PipeIo,
    HttpTransport,
    HttpStatus,
    ResponseTooLarge,
    InvalidEngineReply,
    EngineStateError,
    IncompatibleEngine,
    UnexpectedContainer,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum EngineReason {
    PermissionDenied,
    ResourceExhausted,
    RuntimeFailure,
    FilesystemFailure,
    Unspecified,
}

#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
struct Diagnostic {
    code: ErrorCode,
    os_error: Option<i32>,
    http_status: Option<u16>,
    engine_reason: Option<EngineReason>,
}

impl Diagnostic {
    const fn new(code: ErrorCode) -> Self {
        Self {
            code,
            os_error: None,
            http_status: None,
            engine_reason: None,
        }
    }

    fn http(status: u16, body: &[u8]) -> Self {
        #[derive(Deserialize)]
        struct ErrorBody {
            message: String,
        }
        Self {
            http_status: Some(status),
            engine_reason: serde_json::from_slice::<ErrorBody>(body)
                .ok()
                .map(|error| engine_reason(&error.message)),
            ..Self::new(ErrorCode::HttpStatus)
        }
    }
}

// Keep paths and arbitrary Engine error text out of MCP output.
fn engine_reason(message: &str) -> EngineReason {
    let text = message.to_ascii_lowercase();
    if text.contains("permission denied") || text.contains("access is denied") {
        EngineReason::PermissionDenied
    } else if [
        "out of memory",
        "no space left",
        "resource temporarily unavailable",
    ]
    .iter()
    .any(|reason| text.contains(reason))
    {
        EngineReason::ResourceExhausted
    } else if ["snapshotter", "mount", "filesystem"]
        .iter()
        .any(|reason| text.contains(reason))
    {
        EngineReason::FilesystemFailure
    } else if ["containerd", "oci runtime", "runc", "shim"]
        .iter()
        .any(|reason| text.contains(reason))
    {
        EngineReason::RuntimeFailure
    } else {
        EngineReason::Unspecified
    }
}

#[derive(Serialize, JsonSchema)]
pub(super) struct EngineReport {
    pub(super) status: Status,
    stage: Stage,
    api_responding: bool,
    launch_verified: bool,
    engine_version: Option<String>,
    api_version: Option<String>,
    running_containers: Option<u64>,
    total_containers: Option<u64>,
    next_action: NextAction,
    diagnostic: Option<Diagnostic>,
}

pub(super) fn invalid_status() -> EngineReport {
    EngineReport::empty(
        Status::InvalidArgument,
        Stage::Validate,
        NextAction::CorrectArguments,
    )
}

impl EngineReport {
    fn empty(status: Status, stage: Stage, next_action: NextAction) -> Self {
        Self {
            status,
            stage,
            next_action,
            api_responding: false,
            launch_verified: false,
            engine_version: None,
            api_version: None,
            running_containers: None,
            total_containers: None,
            diagnostic: None,
        }
    }
}

pub(super) fn invalid_probe() -> ProbeReport {
    ProbeReport::new(None)
}

#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ProbeReport {
    pub(super) status: Status,
    stage: Stage,
    operation_id: Option<String>,
    container_id: Option<String>,
    container_state: Option<State>,
    exit_code: Option<i64>,
    next_action: NextAction,
    diagnostic: Option<Diagnostic>,
}

impl ProbeReport {
    fn new(operation_id: Option<String>) -> Self {
        Self {
            status: Status::InvalidArgument,
            stage: Stage::Validate,
            operation_id,
            container_id: None,
            container_state: None,
            exit_code: None,
            next_action: NextAction::CorrectArguments,
            diagnostic: None,
        }
    }

    fn conclude(mut self, status: Status, next_action: NextAction) -> Self {
        self.status = status;
        self.next_action = next_action;
        self
    }

    fn failed(mut self, error: Diagnostic) -> Self {
        let (status, next_action) = match (self.stage, error.code, error.http_status) {
            (Stage::Engine, ErrorCode::IncompatibleEngine, _) => {
                (Status::IncompatibleEngine, NextAction::CheckEngineVersion)
            }
            (Stage::Engine | Stage::Inspect, _, _) => {
                (Status::EngineUnavailable, NextAction::CheckDesktopEngine)
            }
            (Stage::Image, _, Some(404)) => (Status::ImageUnavailable, NextAction::LoadProbeImage),
            (Stage::Image, _, _) => (Status::EngineUnavailable, NextAction::CheckDesktopEngine),
            (Stage::Create, _, Some(409)) => (Status::Conflict, NextAction::Observe),
            (Stage::Create, _, Some(400..=499)) => {
                (Status::CreateFailed, NextAction::InspectDockerDiagnostics)
            }
            (Stage::Start, _, Some(400..=499)) => (Status::StartFailed, NextAction::Observe),
            (Stage::Remove, _, Some(400..=499)) => (Status::RemoveFailed, NextAction::Observe),
            _ => (Status::UnknownEffect, NextAction::Observe),
        };
        self.diagnostic = Some(error);
        self.conclude(status, next_action)
    }

    fn observe(mut self, container: &Container) -> Self {
        self.record(container);
        if let Some(message) = container
            .state
            .error
            .as_deref()
            .filter(|message| !message.is_empty())
        {
            self.diagnostic = Some(Diagnostic {
                engine_reason: Some(engine_reason(message)),
                ..Diagnostic::new(ErrorCode::EngineStateError)
            });
        }
        match self.container_state {
            Some(State::Exited) if self.exit_code == Some(0) && self.diagnostic.is_none() => {
                self.conclude(Status::Ready, NextAction::RemoveExitedProbe)
            }
            Some(State::Created) if self.diagnostic.is_some() => {
                self.conclude(Status::StartFailed, NextAction::InspectDockerDiagnostics)
            }
            Some(State::Exited) => {
                self.conclude(Status::ProbeFailed, NextAction::RemoveExitedProbe)
            }
            Some(State::Dead) => {
                self.conclude(Status::ProbeFailed, NextAction::InspectDockerDiagnostics)
            }
            _ => self.conclude(Status::UnknownEffect, NextAction::Observe),
        }
    }

    fn record(&mut self, container: &Container) {
        self.container_id = Some(container.id.clone());
        let state = match container.state.status.as_str() {
            "created" => State::Created,
            "running" => State::Running,
            "exited" => State::Exited,
            "dead" => State::Dead,
            _ => State::Other,
        };
        self.container_state = Some(state);
        self.exit_code = (state == State::Exited).then_some(container.state.exit_code);
    }
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(windows)]
pub(super) async fn local_status() -> EngineReport {
    Engine::new(named_pipe::NamedPipe, Duration::from_secs(5))
        .status()
        .await
}

#[cfg(not(windows))]
pub(super) async fn local_status() -> EngineReport {
    EngineReport::empty(
        Status::UnsupportedHost,
        Stage::Engine,
        NextAction::UseWindowsHost,
    )
}

pub(super) async fn local_probe(input: ProbeInput) -> ProbeReport {
    if !input.valid() {
        return ProbeReport::new(None);
    }
    #[cfg(windows)]
    {
        Engine::new(
            named_pipe::NamedPipe,
            Duration::from_secs(input.timeout_seconds.into()),
        )
        .probe(input)
        .await
    }
    #[cfg(not(windows))]
    {
        let mut report = ProbeReport::new(Some(input.operation_id));
        report.stage = Stage::Engine;
        report.conclude(Status::UnsupportedHost, NextAction::UseWindowsHost)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Get,
    Post,
    Delete,
}

struct Response {
    status: u16,
    body: Vec<u8>,
}

trait Transport {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> Result<Response, Diagnostic>;
}

struct Engine<T> {
    transport: T,
    deadline: Instant,
}

impl<T: Transport> Engine<T> {
    fn new(transport: T, timeout: Duration) -> Self {
        Self {
            transport,
            deadline: Instant::now() + timeout,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        expected: u16,
    ) -> Result<Vec<u8>, Diagnostic> {
        if Instant::now() >= self.deadline {
            return Err(Diagnostic::new(ErrorCode::Timeout));
        }
        let response = timeout_at(self.deadline, self.transport.request(method, path, body))
            .await
            .map_err(|_| Diagnostic::new(ErrorCode::Timeout))??;
        if response.status != expected {
            return Err(Diagnostic::http(response.status, &response.body));
        }
        Ok(response.body)
    }

    async fn get<D: DeserializeOwned>(&self, path: &str) -> Result<D, Diagnostic> {
        decode(&self.request(Method::Get, path, Vec::new(), 200).await?)
    }

    async fn inspect(
        &self,
        containers: &str,
        container: &str,
    ) -> Result<Option<Container>, Diagnostic> {
        match self.get(&format!("{containers}/{container}/json")).await {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.http_status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn status(&self) -> EngineReport {
        let mut report = EngineReport::empty(
            Status::EngineUnavailable,
            Stage::Engine,
            NextAction::CheckDesktopEngine,
        );
        let body = match self.request(Method::Get, "/version", Vec::new(), 200).await {
            Ok(body) => body,
            Err(error) => {
                report.api_responding = error.http_status.is_some();
                report.diagnostic = Some(error);
                return report;
            }
        };
        report.api_responding = true;
        let version: Version = match decode(&body) {
            Ok(version) => version,
            Err(error) => {
                report.diagnostic = Some(error);
                return report;
            }
        };
        let version = match version.negotiate() {
            Ok(version) => version,
            Err(error) => {
                report.status = Status::IncompatibleEngine;
                report.next_action = NextAction::CheckEngineVersion;
                report.diagnostic = Some(error);
                return report;
            }
        };
        report.stage = Stage::Inventory;
        report.engine_version = Some(version.version);
        report.api_version = Some(version.api.clone());
        match self.get::<Info>(&format!("/v{}/info", version.api)).await {
            Ok(info) if info.containers_running <= info.containers => {
                report.status = Status::Ready;
                report.running_containers = Some(info.containers_running);
                report.total_containers = Some(info.containers);
                report.next_action = NextAction::None;
            }
            Ok(_) => report.diagnostic = Some(Diagnostic::new(ErrorCode::InvalidEngineReply)),
            Err(error) => report.diagnostic = Some(error),
        }
        report
    }

    async fn probe(&self, input: ProbeInput) -> ProbeReport {
        let mut report = ProbeReport::new(Some(input.operation_id.clone()));
        report.stage = Stage::Engine;
        let version: Version = match self.get("/version").await {
            Ok(version) => version,
            Err(error) => return report.failed(error),
        };
        let version = match version.negotiate() {
            Ok(version) => version,
            Err(error) => return report.failed(error),
        };
        let root = format!("/v{}", version.api);
        let containers = format!("{root}/containers");
        let name = format!("alegria-site-probe-{}", input.operation_id);

        report.stage = Stage::Inspect;
        match self.inspect(&containers, &name).await {
            Ok(Some(container)) if !container.owned_by(&name, &input) => {
                return report.conclude(Status::Conflict, NextAction::CheckProbeIdentity)
            }
            Ok(Some(container)) if input.action == Action::Remove => {
                report.record(&container);
                if report.container_state != Some(State::Exited) {
                    return report.conclude(Status::Conflict, NextAction::Observe);
                }
                return self.remove(report, &containers, &container.id).await;
            }
            Ok(Some(container)) => return report.observe(&container),
            Ok(None) if input.action != Action::Run => {
                return report.conclude(Status::NotFound, NextAction::CheckProbeIdentity)
            }
            Ok(None) => {}
            Err(error) => return report.failed(error),
        }

        report.stage = Stage::Image;
        let image: Image = match self
            .get(&format!("{root}/images/{}/json", input.image_id))
            .await
        {
            Ok(image) => image,
            Err(error) => return report.failed(error),
        };
        if !image.can_run(&input.image_id) {
            return report.conclude(Status::ImageUnavailable, NextAction::LoadProbeImage);
        }

        report.stage = Stage::Create;
        let configuration = CreateConfig::new(&input);
        let body = serde_json::to_vec(&configuration).expect("probe configuration serializes");
        let path = format!("{containers}/create?name={name}");
        let created: Created = match self
            .request(Method::Post, &path, body, 201)
            .await
            .and_then(|body| decode(&body))
        {
            Ok(created) => created,
            Err(error) => return report.failed(error),
        };
        if !is_hex(&created.id, 64) {
            return report.failed(Diagnostic::new(ErrorCode::InvalidEngineReply));
        }
        report.container_id = Some(created.id.clone());
        report.container_state = Some(State::Created);

        report.stage = Stage::Start;
        let path = format!("{containers}/{}/start", created.id);
        if let Err(error) = self.request(Method::Post, &path, Vec::new(), 204).await {
            return report.failed(error);
        }

        report.stage = Stage::Verify;
        loop {
            let observed = match self.inspect(&containers, &created.id).await {
                Ok(Some(container))
                    if container.id == created.id && container.owned_by(&name, &input) =>
                {
                    container
                }
                Ok(_) => return report.failed(Diagnostic::new(ErrorCode::UnexpectedContainer)),
                Err(error) => return report.failed(error),
            };
            if matches!(observed.state.status.as_str(), "exited" | "dead")
                || observed
                    .state
                    .error
                    .as_deref()
                    .is_some_and(|error| !error.is_empty())
            {
                return report.observe(&observed);
            }
            report.record(&observed);
            if timeout_at(self.deadline, sleep(Duration::from_millis(150)))
                .await
                .is_err()
            {
                return report.failed(Diagnostic::new(ErrorCode::Timeout));
            }
        }
    }

    async fn remove(&self, mut report: ProbeReport, containers: &str, id: &str) -> ProbeReport {
        report.stage = Stage::Remove;
        let path = format!("{containers}/{id}");
        if let Err(error) = self.request(Method::Delete, &path, Vec::new(), 204).await {
            return report.failed(error);
        }
        match self.inspect(containers, id).await {
            Ok(None) => {
                report.container_state = Some(State::Removed);
                report.conclude(Status::Ready, NextAction::None)
            }
            Ok(Some(_)) => report.failed(Diagnostic::new(ErrorCode::UnexpectedContainer)),
            Err(error) => report.failed(error),
        }
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Diagnostic> {
    serde_json::from_slice(bytes).map_err(|_| Diagnostic::new(ErrorCode::InvalidEngineReply))
}

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "Version")]
    version: String,
    #[serde(rename = "ApiVersion")]
    api_version: String,
    #[serde(rename = "MinAPIVersion")]
    min_api_version: String,
    #[serde(rename = "Os")]
    os: String,
}

struct Negotiated {
    version: String,
    api: String,
}

impl Version {
    fn negotiate(self) -> Result<Negotiated, Diagnostic> {
        fn minor(api: &str) -> Option<u16> {
            let digits = api.strip_prefix("1.")?;
            if !(1..=3).contains(&digits.len()) || !digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            digits.parse().ok()
        }
        let incompatible = Diagnostic::new(ErrorCode::IncompatibleEngine);
        let min = minor(&self.min_api_version).ok_or(incompatible)?;
        let max = minor(&self.api_version).ok_or(incompatible)?.min(MAX_API);
        if self.os != "linux"
            || max < min.max(MIN_API)
            || self.version.is_empty()
            || self.version.len() > 80
            || !self
                .version
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
        {
            return Err(incompatible);
        }
        Ok(Negotiated {
            version: self.version,
            api: format!("1.{max}"),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Info {
    containers: u64,
    containers_running: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Image {
    id: String,
    os: String,
    config: ImageConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ImageConfig {
    entrypoint: Option<Vec<String>>,
    cmd: Option<Vec<String>>,
    volumes: Option<std::collections::BTreeMap<String, serde_json::Value>>,
}

impl Image {
    fn can_run(&self, image_id: &str) -> bool {
        self.id == image_id
            && self.os == "linux"
            && self
                .config
                .volumes
                .as_ref()
                .is_none_or(|volumes| volumes.is_empty())
            && (self
                .config
                .entrypoint
                .as_deref()
                .is_some_and(|entrypoint| entrypoint == ["/hello"])
                || self
                    .config
                    .cmd
                    .as_deref()
                    .is_some_and(|cmd| cmd == ["/hello"]))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Created {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: String,
    name: String,
    image: String,
    config: ContainerConfig,
    state: ContainerState,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerConfig {
    labels: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerState {
    status: String,
    exit_code: i64,
    error: Option<String>,
}

impl Container {
    fn owned_by(&self, name: &str, input: &ProbeInput) -> bool {
        self.name.strip_prefix('/') == Some(name)
            && is_hex(&self.id, 64)
            && self.image == input.image_id
            && self
                .config
                .labels
                .as_ref()
                .and_then(|labels| labels.get(PROBE_LABEL))
                == Some(&input.operation_id)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct CreateConfig<'a> {
    image: &'a str,
    entrypoint: [&'static str; 1],
    cmd: [&'static str; 0],
    user: &'static str,
    network_disabled: bool,
    labels: std::collections::BTreeMap<&'static str, &'a str>,
    host_config: HostConfig,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    network_mode: &'static str,
    readonly_rootfs: bool,
    cap_drop: [&'static str; 1],
    security_opt: [&'static str; 1],
    pids_limit: u8,
    memory: u32,
}

impl<'a> CreateConfig<'a> {
    fn new(input: &'a ProbeInput) -> Self {
        Self {
            image: &input.image_id,
            entrypoint: ["/hello"],
            cmd: [],
            user: "65532:65532",
            network_disabled: true,
            labels: [(PROBE_LABEL, input.operation_id.as_str())].into(),
            host_config: HostConfig {
                network_mode: "none",
                readonly_rootfs: true,
                cap_drop: ["ALL"],
                security_opt: ["no-new-privileges"],
                pids_limit: 32,
                memory: 64 * 1024 * 1024,
            },
        }
    }
}

#[cfg(test)]
mod tests;
