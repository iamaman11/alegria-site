//! Opt-in native Temporal orchestrator for checked, provider-free DAGs.
//! Historical site-specific Workflows remain available only in the explicitly
//! built legacy-workflows variant, never in the generic default binary.
//!
//! This executable is a real package boundary, not another binary in the
//! provider-linked legacy `temporal_worker` Cargo package. Do not register
//! partial Activity sets on the legacy task queue or change V1/V2 histories.

use anyhow::{Context, Result};
use operation_protocol::{OPERATION_DAG_PARENT_QUEUE, OPERATION_DAG_PARENT_QUEUE_V2};
#[cfg(feature = "legacy-qdrant-v1")]
use qdrant_contracts::QDRANT_DAG_PARENT_QUEUE_V1;
use std::env;
use std::time::Duration;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::{Runtime, Worker};
use tokio::{net::TcpStream, time::timeout};
use url::Url;

// Required by native Temporal proc-macro expansions.
use futures_util as _;
use temporalio_common as _;

use trusted_owner_catalog as owner_catalog;
mod direct_pure;
mod native_mcp;
mod native_policy;
mod native_schedule;
mod pure_application;
#[cfg(feature = "legacy-qdrant-v1")]
mod qdrant_child_wire_json;
mod replay;
mod worker_config;
mod workflow;

use worker_config::{
    build_worker_options, checked_live_config, OrchestratorMode, EFFECT_DAG_ORCHESTRATOR_V4_QUEUE,
    EFFECT_DAG_ORCHESTRATOR_V5_QUEUE, PURE_DAG_ORCHESTRATOR_QUEUE, PURE_DAG_ORCHESTRATOR_V4_QUEUE,
    PURE_DAG_ORCHESTRATOR_V5_QUEUE,
};

/// Read-only Docker health probe. A valid local catalog and reachable
/// Temporal TCP endpoint do NOT prove registered pollers, History, SQL,
/// operator admission or a runnable business operation.
async fn check_orchestrator_dependency_health() -> Result<()> {
    let config = checked_live_config(|name| env::var(name).ok())?;
    if matches!(
        config.mode,
        OrchestratorMode::OperationDagV1 | OrchestratorMode::OperationDagV2Validated
    ) {
        let path = env::var("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("generic DAG health requires installed trusted route catalog")?;
        owner_catalog::load_trusted_owner_catalog(std::path::Path::new(&path))?;
    }
    let url = Url::parse(&config.temporal_url)?;
    let host = url.host_str().context("Temporal URL host missing")?;
    let port = url
        .port_or_known_default()
        .context("Temporal URL port missing")?;
    timeout(
        Duration::from_millis(1500),
        TcpStream::connect((host, port)),
    )
    .await
    .context("Temporal TCP probe timed out")??;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    // Replay happens before opt-in config, network, runtime or subscriber.
    // A replay-only invocation must not require provider secrets or database.
    let mut args = env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == std::ffi::OsStr::new("--serve-native-mcp") {
            anyhow::ensure!(args.next().is_none(), "unexpected native MCP arguments");
            native_mcp::serve().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--list-pure-operations") {
            anyhow::ensure!(args.next().is_none(), "unexpected catalog arguments");
            direct_pure::list_from_env()?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--get-pure-operation") {
            anyhow::ensure!(args.next().is_none(), "unexpected operation arguments");
            direct_pure::get_operation_from_stdin()?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--validate-pure-one") {
            anyhow::ensure!(args.next().is_none(), "unexpected validation arguments");
            direct_pure::validate_from_stdin(false)?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--validate-pure-recipe") {
            anyhow::ensure!(args.next().is_none(), "unexpected validation arguments");
            direct_pure::validate_from_stdin(true)?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--run-pure-one") {
            anyhow::ensure!(args.next().is_none(), "unexpected pure operation arguments");
            direct_pure::run_from_stdin(false, true).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--run-pure-recipe") {
            anyhow::ensure!(args.next().is_none(), "unexpected pure recipe arguments");
            direct_pure::run_from_stdin(true, true).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--start-pure-one") {
            anyhow::ensure!(args.next().is_none(), "unexpected pure Start arguments");
            direct_pure::run_from_stdin(false, false).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--start-pure-recipe") {
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected pure recipe Start arguments"
            );
            direct_pure::run_from_stdin(true, false).await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--read-pure-run") {
            anyhow::ensure!(
                args.next().is_none(),
                "unexpected pure run reader arguments"
            );
            direct_pure::read_run_from_env().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--diagnose-pure-runtime") {
            anyhow::ensure!(args.next().is_none(), "unexpected diagnostic arguments");
            direct_pure::diagnostics_from_env().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--compare-pure-runs") {
            anyhow::ensure!(args.next().is_none(), "unexpected comparison arguments");
            direct_pure::compare_runs_from_stdin().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--cancel-pure-run") {
            anyhow::ensure!(args.next().is_none(), "unexpected cancellation arguments");
            direct_pure::cancel_run_from_env().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--healthcheck") {
            anyhow::ensure!(args.next().is_none(), "unexpected healthcheck arguments");
            check_orchestrator_dependency_health().await?;
            return Ok(());
        }
        if argument == std::ffi::OsStr::new("--replay-history")
            || argument == std::ffi::OsStr::new("--replay-pure-v4-history")
            || argument == std::ffi::OsStr::new("--replay-pure-v5-history")
            || argument == std::ffi::OsStr::new("--replay-effect-history")
            || argument == std::ffi::OsStr::new("--replay-v5-effect-history")
            || argument == std::ffi::OsStr::new("--replay-qdrant-effect-history")
            || argument == std::ffi::OsStr::new("--replay-operation-dag-v1-history")
            || argument == std::ffi::OsStr::new("--replay-operation-dag-v2-history")
            || argument == std::ffi::OsStr::new("--replay-scheduled-recipe-history")
        {
            let queue = if argument == std::ffi::OsStr::new("--replay-pure-v4-history") {
                PURE_DAG_ORCHESTRATOR_V4_QUEUE
            } else if argument == std::ffi::OsStr::new("--replay-pure-v5-history") {
                PURE_DAG_ORCHESTRATOR_V5_QUEUE
            } else if argument == std::ffi::OsStr::new("--replay-scheduled-recipe-history") {
                native_schedule::QUEUE
            } else if argument == std::ffi::OsStr::new("--replay-operation-dag-v2-history") {
                OPERATION_DAG_PARENT_QUEUE_V2
            } else if argument == std::ffi::OsStr::new("--replay-operation-dag-v1-history") {
                OPERATION_DAG_PARENT_QUEUE
            } else if argument == std::ffi::OsStr::new("--replay-qdrant-effect-history") {
                #[cfg(feature = "legacy-qdrant-v1")]
                {
                    QDRANT_DAG_PARENT_QUEUE_V1
                }
                #[cfg(not(feature = "legacy-qdrant-v1"))]
                {
                    anyhow::bail!(
                        "frozen Qdrant V1 replay requires legacy-qdrant-v1 binary feature"
                    )
                }
            } else if argument == std::ffi::OsStr::new("--replay-v5-effect-history") {
                EFFECT_DAG_ORCHESTRATOR_V5_QUEUE
            } else if argument == std::ffi::OsStr::new("--replay-effect-history") {
                EFFECT_DAG_ORCHESTRATOR_V4_QUEUE
            } else {
                PURE_DAG_ORCHESTRATOR_QUEUE
            };
            let path = args
                .next()
                .context("history replay requires one JSON file")?;
            anyhow::ensure!(args.next().is_none(), "unexpected replay arguments");
            replay::replay_history_for_queue(std::path::Path::new(&path), queue).await?;
            println!("CI_TEMPORAL_ORCHESTRATOR_REPLAY=PASS");
            return Ok(());
        }
        anyhow::bail!("unexpected temporal_orchestrator argument: {argument:?}");
    }
    anyhow::ensure!(
        !cfg!(feature = "native-policy"),
        "native-policy executable is a client only; use the default worker binary"
    );
    let config = checked_live_config(|name| env::var(name).ok())?;
    if matches!(
        config.mode,
        OrchestratorMode::OperationDagV1 | OrchestratorMode::OperationDagV2Validated
    ) {
        // A caller-controlled DAG never chooses a Workflow Type or queue.
        // Only an operator-provisioned, process-local immutable catalog can
        // register owner contracts; a missing catalog is a startup failure.
        let path = env::var("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("generic DAG requires an operator-owned trusted route catalog path")?;
        let catalog = owner_catalog::load_trusted_owner_catalog(std::path::Path::new(&path))?;
        workflow::install_owner_catalog(catalog)?;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let options = RuntimeOptions::builder()
        .build()
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let runtime = Runtime::from_current_tokio(options)?;
    let identity = format!(
        "alegria-checked-orchestrator@{}:{}:{}",
        env::var("HOSTNAME").unwrap_or_else(|_| "unknown-host".to_owned()),
        std::process::id(),
        config.source_sha
    );
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&config.temporal_url)?)
            .identity(identity)
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&config.namespace).build())
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let worker_options = build_worker_options(&config)?;
    tracing::info!(
        task_queue = config.mode.task_queue(),
        source_sha = %config.source_sha,
        versioning = config.versioning,
        "starting isolated provider-free Temporal operation orchestrator"
    );
    Worker::new(&runtime, client, worker_options)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .run()
        .await?;
    Ok(())
}
