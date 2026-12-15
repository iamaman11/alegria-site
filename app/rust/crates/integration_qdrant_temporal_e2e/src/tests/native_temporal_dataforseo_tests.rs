// Physical DataForSEO fixture restart and ambiguous POST, plus a paid
// History/SQL admission and over-budget denial before any external request.
// Ordinary CI uses disposable invalid credentials. The separate ignored
// acceptance entry point requires explicit authorization and a private
// real credential file. It shares the exact native owner/governance path.

#[cfg(feature = "e2e")]
fn dataforseo_v2_fixture(
    run_id: Uuid,
    tenant: &str,
    keyword: &str,
    build_id: &str,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    use dataforseo_contracts::{
        DataForSeoGoogleOrganicSearchInputV2, DataForSeoGoogleOrganicSearchV2,
        INPUT_PORT, OUTPUT_PORT, SERP_SCHEMA_REVISION,
    };
    use dataforseo_contracts::serp_target::{DesktopOs, SerpTarget};
    use operation_protocol::RunScope;
    let scope = RunScope {
        tenant_id: tenant.to_owned(),
        run_id: run_id.to_string(),
    };
    let input = DataForSeoGoogleOrganicSearchInputV2 {
        schema_revision: SERP_SCHEMA_REVISION,
        scope: scope.clone(),
        keyword: keyword.to_owned(),
        language_code: "en".into(),
        location_code: 2840,
        depth: 5,
        target: SerpTarget::Desktop(DesktopOs::Windows),
        max_cost_usd_micros: 100_000,
    };
    let bytes = serde_json::to_vec(&input).unwrap();
    dataforseo_single_node_fixture::<DataForSeoGoogleOrganicSearchV2>(
        scope, bytes, build_id, INPUT_PORT, OUTPUT_PORT,
    )
}

#[cfg(feature = "e2e")]
fn dataforseo_single_node_fixture<O: operation_protocol::Operation>(
    scope: operation_protocol::RunScope,
    bytes: Vec<u8>,
    build_id: &str,
    input_port: &str,
    output_port: &str,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    use dataforseo_contracts::DATAFORSEO_OWNER_QUEUE_V1;
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact,
        OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash,
        TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        OWNER_OPERATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let contract = O::contract();
    let mut catalog = ContractCatalog::default();
    catalog.register::<O>().unwrap();
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: contract.effects.clone(),
        external_artifacts: BTreeMap::from([(
            "external_serp_query".into(),
            ExternalArtifact {
                schema: contract.inputs[&input_port.into()].clone(),
                scope: scope.clone(),
                provenance: "ci-independent-stub-query".into(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "serp_search".into(),
            operation: contract.reference.clone(),
            inputs: BTreeMap::from([(
                input_port.into(),
                ArtifactBinding::External {
                    artifact: "external_serp_query".into(),
                },
            )]),
            outputs: BTreeMap::from([(output_port.into(), "serp_discovery".into())]),
            after: BTreeSet::new(),
            permitted_effects: contract.effects.clone(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(&catalog)
    .unwrap();
    let route = PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint().unwrap(),
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: DATAFORSEO_OWNER_QUEUE_V1.into(),
        build_id: build_id.into(),
    };
    let mut routes = TrustedRouteCatalog::default();
    routes.register(contract.clone(), route).unwrap();
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "external_serp_query".into(),
            AdmittedArtifactV1 {
                schema: contract.inputs[&input_port.into()].clone(),
                scope,
                provenance: "ci-independent-stub-query".into(),
                payload: bytes.clone(),
            },
        )]),
        owner_commands: BTreeMap::from([(
            "serp_search".into(),
            OwnerCommandWireV1 {
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: bytes,
            },
        )]),
        pinned_routes: routes.trusted_snapshot_for([&contract.reference]).unwrap(),
        plan,
    };
    routes.validate_run_routes(&run).unwrap();
    (run, routes)
}

#[cfg(feature = "e2e")]
struct DataForSeoNativeRoles {
    operator_secret: PathBuf,
    worker_secret: PathBuf,
    tenant: String,
}

#[cfg(feature = "e2e")]
impl Drop for DataForSeoNativeRoles {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.operator_secret);
        let _ = fs::remove_file(&self.worker_secret);
    }
}

#[cfg(feature = "e2e")]
async fn dataforseo_native_roles(
    pg: &PostgresHarness,
    tenant: &str,
    paid: bool,
) -> DataForSeoNativeRoles {
    let nonce = Uuid::new_v4().simple().to_string();
    let issuer = format!("dfs_issuer_{nonce}");
    let worker = format!("dfs_worker_{nonce}");
    const PASSWORD: &str = "disposable_dataforseo_owner_password";
    let capabilities = if paid {
        format!(
            "GRANT INSERT ON pipeline.dataforseo_paid_owner_admissions_v2 TO {issuer};
             GRANT EXECUTE ON FUNCTION pipeline.lookup_dataforseo_paid_owner_admission_v2(
                 TEXT,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BIGINT),
                 pipeline.begin_dataforseo_paid_owner_v2(UUID,BYTEA,TEXT,BIGINT),
                 pipeline.record_dataforseo_paid_task_v2(UUID,BYTEA,TEXT,TEXT,BYTEA,BIGINT),
                 pipeline.read_dataforseo_paid_evidence_v2(UUID,BYTEA,TEXT),
                 pipeline.confirm_dataforseo_paid_owner_v2(
                     UUID,BYTEA,TEXT,TEXT,BYTEA,BYTEA,BYTEA,BIGINT) TO {worker};"
        )
    } else {
        format!(
            "GRANT INSERT ON pipeline.dataforseo_owner_admissions_v1 TO {issuer};
             GRANT EXECUTE ON FUNCTION pipeline.lookup_dataforseo_owner_admission_v1(
                 TEXT,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BIGINT),
                 pipeline.begin_dataforseo_owner_v1(UUID,BYTEA,TEXT,BIGINT),
                 pipeline.record_stub_dataforseo_task_v1(UUID,BYTEA,TEXT,TEXT),
                 pipeline.lookup_stub_dataforseo_task_v1(UUID,BYTEA,TEXT),
                 pipeline.confirm_dataforseo_owner_v1(UUID,BYTEA,TEXT,TEXT,BYTEA,BYTEA,BIGINT),
                 pipeline.read_confirmed_dataforseo_owner_receipt_v1(UUID,BYTEA,TEXT)
               TO {worker};"
        )
    };
    // Only fixed ASCII prefixes and UUID hex enter these disposable DDL names.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {worker} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {issuer},{worker};
         GRANT USAGE ON SCHEMA pipeline TO {issuer},{worker};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1 TO {issuer};
         GRANT EXECUTE ON FUNCTION pipeline.operation_dag_governance_matches_v2(
             UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BOOLEAN) TO {issuer};
         {capabilities}"
    )))
    .execute(&pg.pool)
    .await
    .expect("create two independent DataForSEO LOGINs");
    for role in [&issuer, &worker] {
        sqlx::query(
            "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)",
        )
        .bind(role)
        .bind(tenant)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    let url = |role: &str| {
        let prefix = "postgres://postgres:postgres_password@";
        assert!(pg.database_url.starts_with(prefix));
        pg.database_url
            .replacen(prefix, &format!("postgres://{role}:{PASSWORD}@"), 1)
    };
    DataForSeoNativeRoles {
        operator_secret: secret("ci-dataforseo-independent-issuer", &url(&issuer)),
        worker_secret: secret("ci-dataforseo-effect-worker", &url(&worker)),
        tenant: tenant.into(),
    }
}

#[cfg(feature = "e2e")]
struct PaidStartGrant {
    request_id: Uuid,
    nonce: Uuid,
    starter: sqlx::PgPool,
}

#[cfg(feature = "e2e")]
async fn reserve_paid_query_grant(
    pg: &PostgresHarness,
    run: &operation_protocol::OperationDagRunV6,
    context: &str,
    parent_id: &str,
) -> PaidStartGrant {
    use operation_protocol::owner_content_hash;

    let suffix = Uuid::new_v4().simple().to_string();
    let approver = format!("dfs_approver_{suffix}");
    let issuer = format!("dfs_grant_{suffix}");
    let starter = format!("dfs_start_{suffix}");
    const PASSWORD: &str = "disposable_paid_start_password";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {approver} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {issuer} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {starter} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {approver},{issuer},{starter};
         GRANT USAGE ON SCHEMA pipeline TO {approver},{issuer},{starter};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approver};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer};
         GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
             pipeline.one_step_expected_valid_v1(jsonb,text) TO {approver},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
             uuid,uuid,text,text,text,text,text,uuid),
             pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
             pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)
             TO {starter};"
    )))
    .execute(&pg.pool)
    .await
    .expect("independent paid Start principals");
    let tenant = &run.plan.scope.tenant_id;
    for role in [&approver, &issuer, &starter] {
        sqlx::query(
            "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)",
        )
        .bind(role)
        .bind(tenant)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    let pool_for = |role: &str| {
        sqlx::PgPool::connect_lazy(&pg.database_url.replacen(
            "postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{PASSWORD}@"),
            1,
        ))
        .unwrap()
    };
    let approval_pool = pool_for(&approver);
    let issuer_pool = pool_for(&issuer);
    let starter_pool = pool_for(&starter);
    let limits = serde_json::json!({
        "max_admitted_source_bytes": 65536,
        "max_effect_dispatches": 1,
        "max_provider_requests": 1,
        "currency_code": "USD",
        "max_charge_minor_units": 10
    });
    let expected = serde_json::json!({
        "schema_revision": 1,
        "plan_hash": run.plan.hash,
        "command_hashes": {
            "serp_search": owner_content_hash(&run.owner_commands[&"serp_search".into()].command_bytes)
        },
        "source_payload_hashes": {
            "external_serp_query": owner_content_hash(&run.admitted[&"external_serp_query".into()].payload)
        }
    });
    assert_eq!(
        expected["command_hashes"]["serp_search"],
        expected["source_payload_hashes"]["external_serp_query"]
    );
    for (statement, role) in [
        (
            "INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
             (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
             VALUES ($1::name,$2,$3,'ci-user','ci-paid',$4::jsonb)",
            &approver,
        ),
        (
            "INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
             (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
             VALUES ($1::name,$2,$3,'ci-user','ci-paid',$4::jsonb)",
            &starter,
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(role)
            .bind(context)
            .bind(tenant)
            .bind(limits.to_string())
            .execute(&pg.pool)
            .await
            .unwrap();
    }
    assert_eq!(run.plan.nodes.len(), 1);
    let operation = &run.plan.nodes[0].operation;
    let request_id = Uuid::new_v4();
    let auth_id = Uuid::new_v4();
    let run_id = Uuid::parse_str(&run.plan.scope.run_id).unwrap();
    for (statement, pool) in [
        (
            "INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
               (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
                context_key,operation_id,operation_revision,parent_workflow_id,
                plan_hash,expected_start,limits,expires_at)
             VALUES ($1,$2,$3,$4,'ci-user','ci-paid',$5,
                 $10,$11,$6,$7,$8::jsonb,$9::jsonb,
                 clock_timestamp()+interval '5 minutes')",
            &approval_pool,
        ),
        (
            "INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
               (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
                context_key,operation_id,operation_revision,parent_workflow_id,
                plan_hash,expected_start,limits,expires_at)
             VALUES ($1,$2,$3,$4,'ci-user','ci-paid',$5,
                 $10,$11,$6,$7,$8::jsonb,$9::jsonb,
                 clock_timestamp()+interval '4 minutes')",
            &issuer_pool,
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(auth_id)
            .bind(request_id)
            .bind(run_id)
            .bind(tenant)
            .bind(context)
            .bind(parent_id)
            .bind(run.plan.hash.as_str())
            .bind(expected.to_string())
            .bind(limits.to_string())
            .bind(operation.id.as_str())
            .bind(i32::try_from(operation.revision).unwrap())
            .execute(pool)
            .await
            .unwrap();
    }
    let nonce = Uuid::new_v4();
    let reserved: bool = sqlx::query_scalar(
        "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(request_id)
    .bind(run_id)
    .bind(tenant)
    .bind("ci-user")
    .bind("ci-paid")
    .bind(context)
    .bind(run.plan.hash.as_str())
    .bind(nonce)
    .fetch_one(&starter_pool)
    .await
    .unwrap();
    assert!(
        reserved,
        "exact independent query must reserve without fake source"
    );
    let unknown: bool =
        sqlx::query_scalar("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
            .bind(request_id)
            .bind(nonce)
            .fetch_one(&starter_pool)
            .await
            .unwrap();
    assert!(unknown);
    approval_pool.close().await;
    issuer_pool.close().await;
    PaidStartGrant {
        request_id,
        nonce,
        starter: starter_pool,
    }
}

#[cfg(feature = "e2e")]
struct DataForSeoHttpFixture {
    endpoint: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    allow_resume: std::sync::Arc<std::sync::atomic::AtomicBool>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "e2e")]
impl DataForSeoHttpFixture {
    fn start() -> Self {
        use std::io::{Read, Write};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let logged = requests.clone();
        let allow_resume = Arc::new(AtomicBool::new(false));
        let release = allow_resume.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut get_count = 0;
            while !stopping.load(Ordering::SeqCst) {
                let (mut socket, address) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                    Err(error) => panic!("loopback fixture accept: {error}"),
                };
                assert!(address.ip().is_loopback());
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut raw = Vec::new();
                let mut buf = [0_u8; 2048];
                let header_end = loop {
                    let n = socket.read(&mut buf).unwrap();
                    assert!(
                        n > 0 && raw.len() + n < 8192,
                        "bounded fixture HTTP request"
                    );
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|part| part == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let length = String::from_utf8_lossy(&raw[..header_end])
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|size| size.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                while raw.len() - header_end < length {
                    let n = socket.read(&mut buf).unwrap();
                    assert!(n > 0 && raw.len() + n < 8192);
                    raw.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8(raw).unwrap();
                logged.lock().unwrap().push(request.clone());
                let path = request.lines().next().unwrap_or("");
                if path.starts_with("POST /v3/serp/google/organic/task_post ") {
                    if request.contains("ambiguous owner task") {
                        // Remote server accepted the connection/request but
                        // the response is lost: the owner must NEVER re-POST.
                        continue;
                    }
                    let body = r#"{"status_code":20000,"tasks":[{"status_code":20100,"id":"stub-serp-71"}]}"#;
                    write_http_fixture_response(&mut socket, "200 OK", body);
                } else if path
                    .starts_with("GET /v3/serp/google/organic/task_get/advanced/stub-serp-71 ")
                {
                    get_count += 1;
                    if get_count == 1 {
                        // Hold the GET while the runner kills the physical
                        // Worker. No ack/receipt can be recorded this way.
                        while !release.load(Ordering::SeqCst) && !stopping.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        continue;
                    }
                    let body = r#"{"status_code":20000,"tasks":[{"status_code":20000,"result":[{"items":[{"type":"organic","rank_absolute":1,"title":"Offline fixture","url":"https://example.org/offline","description":"Test only"}]}]}]}"#;
                    write_http_fixture_response(&mut socket, "200 OK", body);
                } else {
                    write_http_fixture_response(&mut socket, "404 Not Found", "{}");
                }
            }
            fn write_http_fixture_response(
                stream: &mut std::net::TcpStream,
                status: &str,
                body: &str,
            ) {
                let bytes = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(bytes.as_bytes()).unwrap();
            }
        });
        Self {
            endpoint,
            requests,
            allow_resume,
            stop,
            thread: Some(thread),
        }
    }

    fn count(&self, prefix: &str, contains: &str) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.starts_with(prefix) && request.contains(contains))
            .count()
    }
}

#[cfg(feature = "e2e")]
impl Drop for DataForSeoHttpFixture {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        self.allow_resume.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.thread.take() {
            handle.join().expect("stub loopback fixture must terminate");
        }
    }
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn dataforseo_native_v2_temporal_sql_http_restart_and_ambiguous_post() {
    dataforseo_native_acceptance(None).await;
}

#[cfg(feature = "e2e")]
struct AuthorizedPaidAcceptance {
    credentials_file: PathBuf,
    ceiling_usd_micros: u64,
    demand: Option<AuthorizedDemand>,
}

#[cfg(feature = "e2e")]
struct AuthorizedDemand {
    case: &'static str,
    period: dataforseo_contracts::demand::DemandPeriodV1,
    mode: dataforseo_contracts::demand::DemandModeV1,
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
#[ignore = "one paid provider request requires explicit operator authorization"]
async fn live_paid_dataforseo_and_independent_serp_persist() {
    let credentials_file = authorized_paid_credentials();
    let ceiling_usd_micros: u64 =
        env::var("CI_DATAFORSEO_STANDARD_PAGE_CEILING_USD_MICROS")
            .expect("operator-confirmed tariff ceiling required")
            .parse().expect("integer USD micros");
    assert!((1..=100_000).contains(&ceiling_usd_micros));
    dataforseo_native_acceptance(Some(AuthorizedPaidAcceptance {
        credentials_file, ceiling_usd_micros, demand: None,
    })).await;
}

#[cfg(feature = "e2e")]
fn authorized_paid_credentials() -> PathBuf {
    assert_eq!(
        env::var("CI_DATAFORSEO_PAID_AUTHORIZED").as_deref(),
        Ok("true"),
        "explicit operator authorization required for one paid request"
    );
    let credentials_file = PathBuf::from(
        env::var_os("CI_DATAFORSEO_PAID_CREDENTIALS_FILE")
            .expect("private mounted real credentials file required"),
    );
    let metadata = fs::symlink_metadata(&credentials_file).expect("credential file metadata");
    assert!(credentials_file.is_absolute()
        && metadata.file_type().is_file()
        && metadata.permissions().mode() & 0o077 == 0
        && (3..=8192).contains(&metadata.len()));
    credentials_file
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
#[ignore = "one explicitly selected paid Demand Standard task requires operator authorization"]
async fn live_paid_demand_standard_and_typed_readback() {
    run_authorized_demand(dataforseo_contracts::demand::DemandModeV1::Standard).await;
}

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
#[ignore = "one explicitly selected paid Demand Live task requires operator authorization"]
async fn live_paid_demand_live_and_typed_readback() {
    run_authorized_demand(dataforseo_contracts::demand::DemandModeV1::Live).await;
}

#[cfg(feature = "e2e")]
async fn run_authorized_demand(mode: dataforseo_contracts::demand::DemandModeV1) {
    use dataforseo_contracts::demand::{DemandModeV1, DemandPeriodV1, KEYWORD_IDEAS_ID, KEYWORD_METRICS_ID};
    use dataforseo_contracts::demand_wire::{LIVE_TASK_MIN_USD_MICROS, STANDARD_TASK_MIN_USD_MICROS};
    let credentials_file = authorized_paid_credentials();
    let selected = env::var("CI_DATAFORSEO_DEMAND_OPERATION")
        .expect("authorize exactly one Demand operation");
    let case = match selected.as_str() {
        KEYWORD_IDEAS_ID => "demand_ideas",
        KEYWORD_METRICS_ID => "demand_metrics",
        _ => panic!("exact Demand operation ID required"),
    };
    let period: DemandPeriodV1 = serde_json::from_str(
        &env::var("CI_DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON")
            .expect("operator-confirmed provider availability required"),
    ).expect("typed available period");
    assert!(period.from.valid() && period.through.valid() && period.from <= period.through);
    let (quote_env, minimum) = match mode {
        DemandModeV1::Standard => ("CI_DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS",STANDARD_TASK_MIN_USD_MICROS),
        DemandModeV1::Live => ("CI_DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS",LIVE_TASK_MIN_USD_MICROS),
    };
    let ceiling_usd_micros: u64 =
        env::var(quote_env).expect("operator-confirmed exact method tariff required")
            .parse().expect("integer USD micros");
    assert!((minimum..=100_000).contains(&ceiling_usd_micros));
    dataforseo_native_acceptance(Some(AuthorizedPaidAcceptance {
        credentials_file, ceiling_usd_micros, demand: Some(AuthorizedDemand { case, period, mode }),
    })).await;
}

#[cfg(feature = "e2e")]
async fn dataforseo_native_acceptance(live: Option<AuthorizedPaidAcceptance>) {
    use dataforseo_contracts::{DataForSeoGoogleOrganicSearchOutputV2, DataForSeoSourceStatusV1};
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, OperationDagReceiptV1, OPERATION_DAG_PARENT_QUEUE_V2,
        OPERATION_DAG_PARENT_TYPE_V2,
    };
    use std::sync::atomic::Ordering;

    let pg = PostgresHarness::start()
        .await
        .expect("physical DataForSEO PostgreSQL");
    mixed_v2_install_native_admissions(&pg.pool).await;
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql"
    ))
    .execute(&pg.pool)
    .await
    .expect("DataForSEO isolated stub-only SQL admission migration");
    for (name, migration) in [
        ("20261127_0002_operation_dag_external_source_attestation_v1", include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql")),
        ("20261127_0003_operation_dag_one_step_request_grants_v1", include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql")),
        ("20261128_0001_dataforseo_paid_owner_v2", include_str!("../../../../../db/migrations/20261128_0001_dataforseo_paid_owner_v2.sql")),
        ("20261203_0006_editorial_generation_at_most_once", include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql")),
        ("20261204_0010_knowledge_vector_at_most_once", include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql")),
        ("20261204_0011_dataforseo_paid_evidence_readback", include_str!("../../../../../db/migrations/20261204_0011_dataforseo_paid_evidence_readback.sql")),
        ("20261204_0012_dataforseo_exact_query_start", include_str!("../../../../../db/migrations/20261204_0012_dataforseo_exact_query_start.sql")),
        ("20261204_0007_native_serp_snapshot_persist", include_str!("../../../../../db/migrations/20261204_0007_native_serp_snapshot_persist.sql")),
        ("20261206_0001_dataforseo_demand_shared_ledger", include_str!("../../../../../db/migrations/20261206_0001_dataforseo_demand_shared_ledger.sql")),
        ("20261206_0002_dataforseo_demand_exact_start", include_str!("../../../../../db/migrations/20261206_0002_dataforseo_demand_exact_start.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("DataForSEO migration {name} failed: {error:?}"));
    }
    let temporal = TemporalHarness::start()
        .await
        .expect("physical DataForSEO Temporal server");
    let stub = DataForSeoHttpFixture::start();
    let parent_bin = binary("INTEGRATION_EFFECT_DAG_WORKER_BIN");
    let pg_bin = binary("INTEGRATION_PG_EFFECT_WORKER_BIN");
    let dataforseo_bin = binary("INTEGRATION_DATAFORSEO_EFFECT_WORKER_BIN");
    let build_id = env::var("GITHUB_SHA").expect("exact SHA of physical owner binaries");
    assert_eq!(build_id.len(), 40);
    let tenant = "ci-dataforseo-native-tenant";
    let success_id = Uuid::new_v4();
    let ambiguous_id = Uuid::new_v4();
    let paid_id = Uuid::new_v4();
    let ideas_id = Uuid::new_v4();
    let metrics_id = Uuid::new_v4();
    let ideas_context = format!("ci-demand-ideas-{ideas_id}");
    let metrics_context = format!("ci-demand-metrics-{metrics_id}");
    let paid_context = format!("ci-dataforseo-paid-{paid_id}");
    let success_context = format!("ci-dataforseo-success-{success_id}");
    let ambiguous_context = format!("ci-dataforseo-ambiguous-{ambiguous_id}");
    // The business-run issuer derives tenant authority from the existing
    // canonical context registry, not from the requested Temporal plan.
    for context in [&success_context, &ambiguous_context, &paid_context, &ideas_context, &metrics_context] {
        sqlx::query(
            "INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
             VALUES ($1,'US','tourist','BY')",
        )
        .bind(context)
        .execute(&pg.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
        )
        .bind(context)
        .bind(tenant)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    let (success, success_routes) =
        dataforseo_v2_fixture(success_id, tenant, "reliable owner task", &build_id);
    let (ambiguous, ambiguous_routes) =
        dataforseo_v2_fixture(ambiguous_id, tenant, "ambiguous owner task", &build_id);
    let paid_keyword = if live.is_some() { "example.org" } else { "independent paid query" };
    let (paid_run, paid_routes) =
        dataforseo_v2_fixture(paid_id, tenant, paid_keyword, &build_id);
    // Use real owner-exported V3 declarations, not the historical V1
    // fixture registry. SERP persistence requires both exact source schemas.
    use operation_protocol::Operation;
    let export = |binary: &PathBuf, flag: &str, count: usize| {
        let result = Command::new(binary).arg(flag)
            .env("WORKER_BUILD_ID", &build_id).output().unwrap();
        assert!(result.status.success(), "native catalog export: {}",
            String::from_utf8_lossy(&result.stderr));
        let document: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(document["schema_revision"], 3);
        assert_eq!(document["entries"].as_array().unwrap().len(), count);
        document
    };
    let mut document = export(&dataforseo_bin, "--export-trusted-catalog-v3", 5);
    let serp_document = export(&pg_bin, "--export-serp-snapshot-catalog", 1);
    let source = &document["entries"][0];
    assert_eq!(
        source["owner_schema"],
        serde_json::to_value(dataforseo_contracts::dataforseo_owner_schema_v3().unwrap()).unwrap()
    );
    assert_eq!(source["route"], serde_json::to_value(&success.pinned_routes[0]).unwrap());
    use dataforseo_contracts::demand::{DiscoverKeywordIdeasV1, QueryKeywordMetricsV1};
    use dataforseo_contracts::research::{DiscoverCompetitorDomainsV1, ReadBacklinksSummaryV1};
    for (index, contract, schema) in [
        (1, DiscoverKeywordIdeasV1::contract(),
         dataforseo_contracts::demand::keyword_ideas_schema_v3().unwrap()),
        (2, QueryKeywordMetricsV1::contract(),
         dataforseo_contracts::demand::keyword_metrics_schema_v3().unwrap()),
        (3, DiscoverCompetitorDomainsV1::contract(),
         dataforseo_contracts::research::competitor_domains_schema_v3().unwrap()),
        (4, ReadBacklinksSummaryV1::contract(),
         dataforseo_contracts::research::backlinks_summary_schema_v3().unwrap()),
    ] {
        let entry = &document["entries"][index];
        assert_eq!(entry["contract"], serde_json::to_value(contract).unwrap());
        assert_eq!(entry["owner_schema"], serde_json::to_value(schema).unwrap());
        assert_eq!(entry["route"]["task_queue"], dataforseo_contracts::DATAFORSEO_OWNER_QUEUE_V1);
    }
    document["entries"].as_array_mut().unwrap().push(serp_document["entries"][0].clone());
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&document);
    let installed = trusted_owner_catalog::load_trusted_owner_bundle(&catalog.0).unwrap();
    for contract in [DiscoverKeywordIdeasV1::contract(), QueryKeywordMetricsV1::contract(),
        DiscoverCompetitorDomainsV1::contract(), ReadBacklinksSummaryV1::contract()] {
        assert_eq!(installed.routes.catalog().contract(&contract.reference), Some(&contract));
        assert_eq!(installed.native_start_mode(&contract.reference),
            Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy));
    }
    let persist_contract = dataforseo_contracts::PersistSerpSnapshotV2::contract();
    assert_eq!(installed.routes.catalog().contract(&persist_contract.reference), Some(&persist_contract));
    let source_contract = dataforseo_contracts::DataForSeoGoogleOrganicSearchV2::contract();
    assert_eq!(source_contract.outputs[&dataforseo_contracts::OUTPUT_PORT.into()],
        persist_contract.inputs[&"discovery".into()]);
    eprintln!("CI_TEMPORAL_DATAFORSEO_NATIVE_V3_CATALOG=PASS");
    let target = |run_id: Uuid| dataforseo_contracts::demand::DemandTargetV1 {
        scope: operation_protocol::RunScope {
            tenant_id: tenant.into(), run_id: run_id.to_string(),
        },
        location_code: 2840,
        language_code: "en".into(),
        search_partners: false,
        period: live.as_ref().and_then(|a| a.demand.as_ref()).map(|d| d.period.clone())
            .unwrap_or(dataforseo_contracts::demand::DemandPeriodV1 {
                from: dataforseo_contracts::demand::DemandMonthV1 { year: 2025, month: 1 },
                through: dataforseo_contracts::demand::DemandMonthV1 { year: 2025, month: 12 },
            }),
        max_cost_usd_micros: 100_000,
        mode: live.as_ref().and_then(|a| a.demand.as_ref()).map(|d| d.mode)
            .unwrap_or(dataforseo_contracts::demand::DemandModeV1::Standard),
    };
    let demand_keyword = if live.as_ref().is_some_and(|a| a.demand.is_some()) {
        "kitchen remodeling"
    } else { "ci fixture" };
    let ideas = dataforseo_contracts::demand::KeywordIdeasRequestV1 {
        schema_revision: 1, target: target(ideas_id), seed_keywords: vec![demand_keyword.into()],
    };
    let metrics = dataforseo_contracts::demand::KeywordMetricsRequestV1 {
        schema_revision: 1, target: target(metrics_id), keywords: vec![demand_keyword.into()],
    };
    let (ideas_run, ideas_routes) = dataforseo_single_node_fixture::<DiscoverKeywordIdeasV1>(
        ideas.target.scope.clone(), serde_json::to_vec(&ideas).unwrap(), &build_id,
        "input", "output",
    );
    let (metrics_run, metrics_routes) = dataforseo_single_node_fixture::<QueryKeywordMetricsV1>(
        metrics.target.scope.clone(), serde_json::to_vec(&metrics).unwrap(), &build_id,
        "input", "output",
    );
    let catalogs = [
        mixed_v6_governance_issuer_catalog(&success, &success_routes),
        mixed_v6_governance_issuer_catalog(&ambiguous, &ambiguous_routes),
        mixed_v6_governance_issuer_catalog(&paid_run, &paid_routes),
        mixed_v6_governance_issuer_catalog(&ideas_run, &ideas_routes),
        mixed_v6_governance_issuer_catalog(&metrics_run, &metrics_routes),
    ];
    let base_roles = mixed_v6_native_owner_roles(&pg, tenant).await;
    let roots = mixed_v2_native_roles(&pg, tenant, &base_roles).await;
    let roles = dataforseo_native_roles(&pg, tenant, false).await;
    let paid_roles = dataforseo_native_roles(&pg, tenant, true).await;
    let locators = MixedV2PrivateLocatorFiles::new();
    // The operator owns only the existing read-only root/History role and
    // this function-only capability, never the paid worker credentials.
    for dsn in [&roots.read_only_url, &roots.foreign_read_only_url] {
        let pool=sqlx::PgPool::connect(dsn).await.unwrap();
        let role:String=sqlx::query_scalar("SELECT session_user::text").fetch_one(&pool).await.unwrap();
        assert!(role.starts_with("v2_") && role.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b==b'_'));
        pool.close().await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "GRANT EXECUTE ON FUNCTION pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text) TO {role};"
        ))).execute(&pg.pool).await.unwrap();
    }
    let demand_reader=locators.request("demand-reader-dsn",&roots.read_only_url);
    let foreign_demand_reader=locators.request("demand-foreign-reader-dsn",&roots.foreign_read_only_url);
    let read_demand_run=|run_id:Uuid, catalog_file:&std::path::Path, offset:u32, limit:u32, foreign:bool| {
        let request=dataforseo_contracts::demand::DemandRunPageRequestV1 {
            canonical_run_id:run_id,
            demand_page:dataforseo_contracts::demand::DemandPageRequestV1 {offset,limit},
        };
        let file=locators.request("demand-user-page",&serde_json::to_string(&request).unwrap());
        Command::new(&pg_bin).arg("--operator-read-dag-run-v2").arg(file)
            .env("ALEGRIA_ENABLE_OPERATION_DAG_READ_V2","true")
            .env("OPERATION_DAG_READ_V2_DATABASE_URL_FILE",if foreign {&foreign_demand_reader} else {&demand_reader})
            .env("OPERATION_DAG_READ_V2_TENANT_ID",if foreign {"ci-unrelated-read-only-tenant"} else {tenant})
            .env("OPERATION_DAG_READ_V2_TEMPORAL_URL",&temporal.temporal_url)
            .env("OPERATION_DAG_READ_V2_TEMPORAL_NAMESPACE",&temporal.namespace)
            .env("OPERATION_DAG_READ_V2_TRUSTED_CATALOG_FILE",catalog_file)
            .env_remove("DATAFORSEO_AUTHORIZATION")
            .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
            .env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
            .env_remove("DATABASE_URL").output().unwrap()
    };
    let serp_role = format!("ci_serp_writer_{}", Uuid::new_v4().simple());
    const SERP_PASSWORD: &str = "disposable_serp_writer_password";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {serp_role} LOGIN NOINHERIT PASSWORD '{SERP_PASSWORD}';
         GRANT USAGE ON SCHEMA pipeline TO {serp_role};
         GRANT EXECUTE ON FUNCTION pipeline.persist_serp_snapshot_v1(uuid,text,text,text,bytea,bytea),
             pipeline.read_serp_snapshot_source_v1(uuid) TO {serp_role};"
    ))).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
        .bind(&serp_role).bind(tenant).execute(&pg.pool).await.unwrap();
    let serp_dsn = pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{serp_role}:{SERP_PASSWORD}@"), 1,
    );
    let serp_file = locators.request("serp-snapshot-writer", &serp_dsn);
    let _pg_guard = ChildGuard(Some(Command::new(&pg_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3", "true")
        .env("ALEGRIA_ENABLE_PG_OWNER_V1", "true")
        .env("PG_EFFECT_WORKER_DATABASE_URL", &base_roles.pg_worker_url)
        .env("PG_SERP_SNAPSHOT_DATABASE_URL_FILE", &serp_file)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
        .env("WORKER_BUILD_ID", &build_id)
        .env("TEMPORAL_URL", &temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE", &temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()));
    let _parent_guard = ChildGuard(Some(
        Command::new(&parent_bin)
            .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION", "true")
            .env(
                "TEMPORAL_ORCHESTRATOR_TASK_QUEUE",
                OPERATION_DAG_PARENT_QUEUE_V2,
            )
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("generic owner-neutral V2 Temporal parent"),
    ));
    let start_worker = || {
        Command::new(&dataforseo_bin)
            .env("ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1", "true")
            .env("DATAFORSEO_STUB_BASE_URL", &stub.endpoint)
            .env("DATAFORSEO_OWNER_DATABASE_URL_FILE", &roles.worker_secret)
            .env("DATAFORSEO_OWNER_TENANT_ID", &roles.tenant)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("independent DataForSEO Temporal Child/Activity worker")
    };
    let mut worker = ChildGuard(Some(start_worker()));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-dataforseo-{}", Uuid::new_v4()),
        &temporal.namespace,
    )
    .await
    .expect("Temporal client");

    // One implementation of the independent Persist Start for all three
    // cases: stub, forged paid-looking input, and genuine paid receipt.
    let persist_snapshot = async |discovery: DataForSeoGoogleOrganicSearchOutputV2,
                                  context: &str,
                                  forged: bool,
                                  paid_source: Option<(Uuid, Uuid, String)>| {
        use operation_protocol::{
            AdmittedArtifactV1, ArtifactBinding, ExecutionPlan, ExternalArtifact,
            OperationDagRunV6, OperationNode, OwnerCommandWireV1, PlanHash, RunScope,
            OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
        };
        use std::collections::{BTreeMap, BTreeSet};
        let governed = forged || paid_source.is_some();
        let discovery = serde_json::to_vec(&discovery).unwrap();
        assert_eq!(
            dataforseo_contracts::decode_serp_persist_input(&discovery).is_ok(),
            governed
        );
        let scope = RunScope {
            tenant_id: tenant.into(), run_id: Uuid::new_v4().to_string(),
        };
        let input = ExternalArtifact {
            schema: persist_contract.inputs[&"discovery".into()].clone(),
            scope: scope.clone(),
            provenance: "ci:independent-serp-discovery".into(),
        };
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION, scope: scope.clone(),
            allowed_effects: persist_contract.effects.clone(),
            external_artifacts: BTreeMap::from([("source".into(), input.clone())]),
            pinned_contracts: Vec::new(),
            nodes: vec![OperationNode {
                instance: "persist".into(), operation: persist_contract.reference.clone(),
                inputs: BTreeMap::from([("discovery".into(), ArtifactBinding::External {
                    artifact: "source".into(),
                })]),
                outputs: BTreeMap::from([("snapshot".into(), "result".into())]),
                after: BTreeSet::new(), permitted_effects: persist_contract.effects.clone(),
            }],
            hash: PlanHash(String::new()),
        }.seal(installed.routes.catalog()).unwrap();
        let persist_run = OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6, plan,
            admitted: BTreeMap::from([("source".into(), AdmittedArtifactV1 {
                schema: input.schema, scope: scope.clone(), provenance: input.provenance,
                payload: discovery.clone(),
            })]),
            owner_commands: BTreeMap::from([("persist".into(), OwnerCommandWireV1 {
                operation: persist_contract.reference.clone(), owner: persist_contract.owner.clone(),
                contract_hash: persist_contract.fingerprint().unwrap(), command_bytes: b"{}".to_vec(),
            })]),
            pinned_routes: installed.routes.trusted_snapshot_for([&persist_contract.reference]).unwrap(),
        };
        let persist_parent_id = operation_dag_parent_workflow_id_v2(&scope.run_id);
        if governed {
            mixed_v2_authorize_business_root(&roots, &persist_run, context, &persist_parent_id).await;
        }
        let handle = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&persist_run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, persist_parent_id.clone()).build(),
        ).await.unwrap();
        if governed {
            let parent_run = handle.info().run_id.clone().expect("SERP parent run ID");
            let locator = locators.request("serp-persist-governance", &serde_json::json!({
                "canonical_run_id": scope.run_id, "context_key": context,
                "parent_workflow_id": persist_parent_id, "parent_workflow_run_id": parent_run,
                "expires_in_seconds": 600
            }).to_string());
            let issuer_catalog = mixed_v6_governance_issuer_catalog(&persist_run, &installed.routes);
            let result = Command::new(&pg_bin)
                .arg("--operator-admit-dag-run-v2").arg(locator)
                .env("ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V2", "true")
                .env("OPERATION_DAG_GOVERNANCE_V2_OPERATOR_DATABASE_URL", &roots.governance_issuer_url)
                .env("OPERATION_DAG_GOVERNANCE_TENANT_ID", tenant)
                .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_URL", &temporal.temporal_url)
                .env("OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE", &temporal.namespace)
                .env("OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE", issuer_catalog)
                .env_remove("DATABASE_URL").output().unwrap();
            assert!(result.status.success(), "SERP governance: {}", String::from_utf8_lossy(&result.stderr));
        }
        let completed = timeout(Duration::from_secs(90),
            handle.get_result(WorkflowGetResultOptions::default()))
            .await.expect("SERP operation must terminate");
        if let Some((source_run_id, source_admission_id, source_dispatch)) = &paid_source {
            let receipt: OperationDagReceiptV1 = completed
                .expect("verified paid discovery must persist independently")
                .to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.order, vec!["persist".into()]);
            let output = &receipt.artifacts[&"result".into()];
            let snapshot: dataforseo_contracts::SerpSnapshotV2 =
                serde_json::from_slice(&output.payload).unwrap();
            assert_eq!(snapshot.source_run_id, *source_run_id);
            assert_eq!(snapshot.source_admission_id, *source_admission_id);
            assert_eq!(&snapshot.source_dispatch_key, source_dispatch);
            assert_eq!(snapshot.query, paid_keyword);
            let discovery_typed: DataForSeoGoogleOrganicSearchOutputV2 =
                serde_json::from_slice(&discovery).unwrap();
            assert_eq!(snapshot.provider_task_id, discovery_typed.provider_task_id);
            assert_eq!(snapshot.organic_result_count as usize, discovery_typed.organic_results.len());
            let owner = &receipt.owner_results[&"persist".into()];
            let child = client.get_workflow_handle::<UntypedWorkflow>(
                receipt.produced_evidence[&"result".into()].child_workflow_id.clone());
            let actual: operation_protocol::OwnerResultV1 = child.get_result(WorkflowGetResultOptions::default())
                .await.expect("independent snapshot Child").to_value(&PayloadConverter::serde_json());
            assert_eq!(operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
                       operation_protocol::canonical_owner_result_hash(owner).unwrap());
            assert_eq!(actual.receipt_bytes, output.payload);
            let row: (Uuid, Uuid, String, String, serde_json::Value) = sqlx::query_as(
                "SELECT r.snapshot_id,r.source_admission_id,r.source_dispatch_key,r.discovery_sha256,s.raw_result
                   FROM pipeline.serp_snapshot_receipts_v1 r
                   JOIN serp.raw_snapshots s ON s.run_id=r.raw_run_id AND s.job_id=r.job_id
                  WHERE r.run_id=$1"
            ).bind(Uuid::parse_str(&scope.run_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
            assert_eq!((row.0,row.1,&row.2,&row.3),
                (snapshot.snapshot_id,*source_admission_id,source_dispatch,&snapshot.discovery_sha256));
            assert_eq!(row.4,serde_json::to_value(&discovery_typed).unwrap());
            let sha: String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                .bind(&discovery).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(snapshot.discovery_sha256,sha);
        } else {
            assert!(completed.is_err(), "unverified discovery cannot create a snapshot");
        }
        let events = handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.unwrap();
        let children = events.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a)) =>
                a.workflow_execution.as_ref().map(|x| x.workflow_id.clone()),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(children.len(), if governed { 2 } else { 1 });
        assert!(children[0].starts_with("alegria-owner-validate-v1-"));
        if governed {
            assert!(children[1].starts_with("alegria-owner-operation-v2-"));
        }
        for child_id in &children {
            let native = client.get_workflow_handle::<UntypedWorkflow>(child_id.clone());
            let history = native.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json().await.unwrap();
            let history_text = std::str::from_utf8(&history).unwrap();
            let expected_failure = if !governed {
                Some("seo.serp_snapshot.fixture_denied")
            } else if paid_source.is_none() && child_id.starts_with("alegria-owner-operation-v2-") {
                assert!(history_text.contains("execute_serp_snapshot_owner_v1"));
                Some("seo.serp_snapshot.source_denied")
            } else {
                None
            };
            if let Some(expected) = expected_failure {
                use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
                let events = native.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let failure = events.iter().find_map(|event| match &event.attributes {
                    Some(Attributes::WorkflowExecutionFailedEventAttributes(a)) => a.failure.as_ref(),
                    _ => None,
                }).expect("actual failed SERP child");
                let diagnostic = std::iter::successors(Some(failure), |f| f.cause.as_deref())
                    .take(16)
                    .find_map(|f| OwnerFailureDiagnosticV1::from_temporal_message(&f.message));
                assert_eq!(diagnostic,Some(OwnerFailureDiagnosticV1 {
                    code:expected.into(),item_index:None,
                }));
            }
            let file = secret("serp-persist-child-history", history_text);
            let replay = Command::new(&pg_bin).arg("--replay-owner-history").arg(&file)
                .env_remove("PG_SERP_SNAPSHOT_DATABASE_URL_FILE")
                .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
                .env_remove("DATABASE_URL").output().unwrap();
            fs::remove_file(file).unwrap();
            assert!(replay.status.success(), "SERP owner replay: {}", String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        }
        let counts: (i64,i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM pipeline.serp_snapshot_receipts_v1),
                    (SELECT count(*) FROM serp.raw_snapshots WHERE run_id=$1)"
        ).bind(&scope.run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts, if paid_source.is_some() { (1,1) } else { (0,0) });
        if paid_source.is_some() {
            eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=paid_discovery_native_snapshot_sql_child_both_replays");
        } else if forged {
            eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=forged_discovery_no_receipt_execution_replay");
            eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=typed_owner_diagnostic_readback");
        } else {
            eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=stub_discovery_validate_only_denied_replay");
            eprintln!("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 evidence=typed_owner_diagnostic_readback");
        }
    };

    for (case, business_id, run, context, issuer_catalog) in [
        (
            "success",
            success_id,
            &success,
            &success_context,
            &catalogs[0],
        ),
        (
            "ambiguous",
            ambiguous_id,
            &ambiguous,
            &ambiguous_context,
            &catalogs[1],
        ),
        ("paid", paid_id, &paid_run, &paid_context, &catalogs[2]),
        ("demand_ideas", ideas_id, &ideas_run, &ideas_context, &catalogs[3]),
        ("demand_metrics", metrics_id, &metrics_run, &metrics_context, &catalogs[4]),
    ] {
        let demand = case.starts_with("demand_");
        // Each opt-in invocation can authorize at most one exact paid task.
        // Ordinary CI still runs every denial and stub fixture.
        if let Some(authorized) = &live {
            if let Some(selected) = &authorized.demand {
                if case != selected.case { continue; }
            } else if demand {
                continue;
            }
        }
        let admission_id = Uuid::new_v4();
        let parent_id = operation_dag_parent_workflow_id_v2(&business_id.to_string());
        let grant = if case == "paid" || demand {
            let mut previous = worker.0.take().unwrap();
            previous.kill().unwrap();
            previous.wait().unwrap();
            let (credentials, ceiling) = match &live {
                Some(authorized) => (
                    authorized.credentials_file.clone(),
                    if authorized.demand.is_some() { "200000".into() }
                    else { authorized.ceiling_usd_micros.to_string() },
                ),
                None => (locators.request(
                    "invalid-paid-credentials",
                    "ci-invalid-login:ci-invalid-password",
                ), "200000".into()),
            };
            let mut paid_command = Command::new(&dataforseo_bin);
            paid_command
                    .env_remove("ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1")
                    .env("ALEGRIA_ENABLE_DATAFORSEO_PAID_OWNER_V2", "true")
                    .env("ALEGRIA_DATAFORSEO_LOCAL_LEGACY_ACCEPTANCE", "true")
                    .env(
                        "DATAFORSEO_OWNER_DATABASE_URL_FILE",
                        &paid_roles.worker_secret,
                    )
                    .env("DATAFORSEO_OWNER_TENANT_ID", tenant)
                    .env_remove("DATAFORSEO_AUTHORIZATION")
                    .env("DATAFORSEO_PAID_CREDENTIALS_FILE", credentials)
                    .env("DATAFORSEO_PAID_STANDARD_PAGE_CEILING_USD_MICROS", ceiling)
                    .env_remove("DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON")
                    .env_remove("DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS")
                    .env_remove("DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS")
                    .env("TEMPORAL_URL", &temporal.temporal_url)
                    .env("TEMPORAL_NAMESPACE", &temporal.namespace)
                    .env_remove("DATABASE_URL");
            if let Some(authorized) = &live {
                if let Some(selected) = &authorized.demand {
                    paid_command
                        .env("DATAFORSEO_DEMAND_AVAILABLE_PERIOD_JSON",
                             serde_json::to_string(&selected.period).unwrap())
                        .env(match selected.mode {
                            dataforseo_contracts::demand::DemandModeV1::Standard => "DATAFORSEO_DEMAND_STANDARD_TASK_CEILING_USD_MICROS",
                            dataforseo_contracts::demand::DemandModeV1::Live => "DATAFORSEO_DEMAND_LIVE_TASK_CEILING_USD_MICROS",
                        }, authorized.ceiling_usd_micros.to_string());
                }
            }
            worker.0 = Some(paid_command.spawn().expect("physical paid owner"));
            mixed_v2_authorize_business_root(&roots, run, context, &parent_id).await;
            Some(reserve_paid_query_grant(&pg, run, context, &parent_id).await)
        } else {
            None
        };
        let parent = client
            .start_workflow(
                UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(run, &PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id.clone()).build(),
            )
            .await
            .expect("start genuine V2 DataForSEO DAG parent");
        let parent_run_id = parent
            .info()
            .run_id
            .clone()
            .expect("server-issued parent run ID");
        if grant.is_none() {
            mixed_v2_authorize_business_root(&roots, run, context, &parent_id).await;
        }
        let root_locator = locators.request(
            "dataforseo-governance",
            &serde_json::json!({
                "canonical_run_id": business_id, "context_key": context,
                "parent_workflow_id": parent_id, "parent_workflow_run_id": parent_run_id,
                "expires_in_seconds": 600
            })
            .to_string(),
        );
        let governance = Command::new(&pg_bin)
            .arg("--operator-admit-dag-run-v2")
            .arg(&root_locator)
            .env(
                "ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V2",
                "true",
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_V2_OPERATOR_DATABASE_URL",
                &roots.governance_issuer_url,
            )
            .env("OPERATION_DAG_GOVERNANCE_TENANT_ID", tenant)
            .env(
                "OPERATION_DAG_GOVERNANCE_TEMPORAL_URL",
                &temporal.temporal_url,
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE",
                &temporal.namespace,
            )
            .env(
                "OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE",
                issuer_catalog,
            )
            .env_remove("DATABASE_URL")
            .output()
            .unwrap();
        assert!(
            governance.status.success(),
            "{case}: business/History root: {}",
            String::from_utf8_lossy(&governance.stderr)
        );
        if let Some(grant) = &grant {
            let parent_sha: String =
                sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                    .bind(serde_json::to_vec(run).unwrap())
                    .fetch_one(&pg.pool)
                    .await
                    .unwrap();
            let confirmed: bool = sqlx::query_scalar(
                "SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)",
            )
            .bind(grant.request_id)
            .bind(grant.nonce)
            .bind(&parent_run_id)
            .bind(parent_sha)
            .fetch_one(&grant.starter)
            .await
            .unwrap();
            assert!(confirmed, "grant must bind real governed parent History");
        }
        let (child_id, child_run_id) = timeout(Duration::from_secs(75), async {
            loop {
                let history = parent
                    .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events()
                    .await
                    .unwrap();
                let validated = history
                    .iter()
                    .filter_map(|event| {
                        if let Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)) =
                            &event.attributes
                        {
                            Some(event.event_id)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                let effect = history.iter().find_map(|event| {
                    let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(attrs)) =
                        &event.attributes
                    else {
                        return None;
                    };
                    let execution = attrs.workflow_execution.as_ref()?;
                    execution
                        .workflow_id
                        .starts_with("alegria-owner-operation-v2-")
                        .then_some((
                            execution.workflow_id.clone(),
                            execution.run_id.clone(),
                            event.event_id,
                        ))
                });
                if let Some((id, run_id, event)) = effect {
                    assert_eq!(
                        validated.len(),
                        1,
                        "{case}: one actual typed ValidateOnly Child must complete"
                    );
                    assert!(
                        validated[0] < event,
                        "{case}: owner effect started before ValidateOnly result"
                    );
                    break (id, run_id);
                }
                sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("DataForSEO V2 ValidateOnly and effect Child not observed");

        if let Some(grant) = grant {
            use temporalio_client::WorkflowExecutionInfo;

            let paid_locator = |grant_id: Uuid| {
                locators.request(
                    "dataforseo-paid-child",
                    &serde_json::json!({
                        "locator": {
                            "admission_id": admission_id, "canonical_run_id": business_id,
                            "parent_workflow_id": parent_id, "parent_workflow_run_id": parent_run_id,
                            "child_workflow_id": child_id, "child_workflow_run_id": child_run_id,
                            "expires_in_seconds": 180
                        },
                        "grant_request_id": grant_id
                    })
                    .to_string(),
                )
            };
            let issue = |path: &PathBuf| {
                Command::new(&dataforseo_bin)
                    .arg("--issue-paid-admission")
                    .arg(path)
                    .env_remove("ALEGRIA_ENABLE_DATAFORSEO_STUB_OPERATOR_V1")
                    .env("ALEGRIA_ENABLE_DATAFORSEO_PAID_OPERATOR_V2", "true")
                    .env("DATAFORSEO_OPERATOR_TRUSTED_BUILD_ID", &build_id)
                    .env(
                        "DATAFORSEO_OPERATOR_DATABASE_URL_FILE",
                        &paid_roles.operator_secret,
                    )
                    .env("DATAFORSEO_OPERATOR_TENANT_ID", tenant)
                    .env("DATAFORSEO_OPERATOR_TEMPORAL_URL", &temporal.temporal_url)
                    .env(
                        "DATAFORSEO_OPERATOR_TEMPORAL_NAMESPACE",
                        &temporal.namespace,
                    )
                    .env_remove("DATABASE_URL")
                    .output()
                    .unwrap()
            };
            let denied = issue(&paid_locator(Uuid::new_v4()));
            assert!(!denied.status.success(), "unrelated grant must fail closed");
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE admission_id=$1",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            assert_eq!(count, 0);
            let accepted = issue(&paid_locator(grant.request_id));
            assert!(
                accepted.status.success(),
                "paid exact History issuer: {}",
                String::from_utf8_lossy(&accepted.stderr)
            );
            if demand && live.is_some() {
                use dataforseo_contracts::demand::{
                    DemandPageRequestV1, DemandResultPageV1, KeywordIdeasResultV1, KeywordMetricsResultV1,
                };
                use dataforseo_contracts::demand_wire::{DemandRead, DemandTaskRequest};
                // Standard provider tasks may take hours; this ignored test
                // never runs in ordinary CI and must not resend on timeout.
                let completed = timeout(Duration::from_secs(6*60*60+120),
                    parent.get_result(WorkflowGetResultOptions::default()))
                    .await.expect("authorized Demand task timed out; reconcile, do not resubmit")
                    .expect("authorized Demand task failed; reconcile, do not resubmit");
                let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
                assert_eq!(receipt.order, vec!["serp_search".into()]);
                let payload = &receipt.artifacts[&"serp_discovery".into()].payload;
                let (evidence, archive) = if case == "demand_ideas" {
                    let result: KeywordIdeasResultV1 = serde_json::from_slice(payload).unwrap();
                    (result.evidence, result.archive)
                } else {
                    let result: KeywordMetricsResultV1 = serde_json::from_slice(payload).unwrap();
                    (result.evidence, result.archive)
                };
                assert_eq!(archive.admission_id, admission_id);
                assert!(evidence.provider_reported_cost_usd_micros <= 100_000);
                let child = WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                    .workflow_id(child_id.clone()).run_id(child_run_id.clone()).build()
                    .bind_untyped(client.clone());
                let actual: operation_protocol::OwnerResultV1 = child.get_result(WorkflowGetResultOptions::default())
                    .await.unwrap().to_value(&PayloadConverter::serde_json());
                assert_eq!(operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
                    operation_protocol::canonical_owner_result_hash(&receipt.owner_results[&"serp_search".into()]).unwrap());
                assert_eq!(actual.dispatch_execution_key, archive.dispatch_execution_key);
                assert_eq!(receipt.produced_evidence[&"serp_discovery".into()].child_workflow_id,child_id);
                let row:(i64,i64,String,i64,Vec<u8>,Vec<u8>,Vec<u8>,Vec<u8>)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 WHERE admission_id=$1),
                            (SELECT count(*) FROM pipeline.dataforseo_paid_owner_posted_tasks_v2 WHERE admission_id=$1),
                            r.provider_task_id,r.actual_cost_usd_micros,r.provider_result_raw_bytes,
                            r.output_bytes,r.receipt_bytes,p.provider_post_response_bytes
                       FROM pipeline.dataforseo_paid_owner_receipts_v2 r
                       JOIN pipeline.dataforseo_paid_owner_posted_tasks_v2 p USING(admission_id)
                       WHERE r.admission_id=$1"
                ).bind(admission_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!((row.0,row.1),(1,1));
                assert_eq!(row.2,evidence.provider_task_id.to_string());
                assert_eq!(u64::try_from(row.3).unwrap(),evidence.provider_reported_cost_usd_micros);
                assert_eq!(operation_protocol::owner_content_hash(&row.4),evidence.provider_response_hash);
                assert_eq!(&row.5,payload);
                assert_eq!(row.6,serde_json::to_vec(&actual).unwrap());
                let child_history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let Some(Attributes::WorkflowExecutionStartedEventAttributes(start)) =
                    &child_history.first().expect("actual owner child History").attributes else {
                    panic!("expected server child start");
                };
                let inputs=&start.input.as_ref().unwrap().payloads;
                assert_eq!(inputs.len(),1);
                let invocation:operation_protocol::OwnerInvocationV1=serde_json::from_slice(&inputs[0].data).unwrap();
                let task=DemandTaskRequest::from_invocation(&invocation).unwrap();
                let post=task.parse_post(&row.7).unwrap();
                let DemandRead::Completed(output)=task.parse_completion(&post,&row.7,&row.4).unwrap() else {
                    panic!("confirmed task must decode");
                };
                assert_eq!(output.archive_reference(admission_id,&actual.dispatch_execution_key,&row.4).unwrap(),archive);
                // Invoke the installed read command with the actual immutable
                // owner invocation, not a caller-provided synthetic result.
                let read_page=|reference:&dataforseo_contracts::demand::DemandArchiveRefV1, page:DemandPageRequestV1| {
                    let file=locators.request("dataforseo-demand-page",&serde_json::json!({
                        "schema_revision":1,"invocation":invocation,"archive":reference,"page":page,
                    }).to_string());
                    Command::new(&dataforseo_bin).arg("--read-demand-result").arg(file)
                        .env("DATAFORSEO_OWNER_DATABASE_URL_FILE",&paid_roles.worker_secret)
                        .env("DATAFORSEO_OWNER_TENANT_ID",tenant)
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE").env_remove("DATABASE_URL")
                        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap()
                };
                for offset in [0,evidence.provider_result_count] {
                    let page=DemandPageRequestV1 { offset,limit:10 };
                    let read=read_page(&archive,page);
                    assert!(read.status.success(),"Demand readback: {}",String::from_utf8_lossy(&read.stderr));
                    let observed:DemandResultPageV1=serde_json::from_slice(&read.stdout).unwrap();
                    assert_eq!(observed,output.page(&archive,page,&row.4).unwrap());
                    let operator_read=read_demand_run(business_id,issuer_catalog,offset,1,false);
                    assert!(operator_read.status.success(),"verified user Demand read: {}",String::from_utf8_lossy(&operator_read.stderr));
                    let verified:dataforseo_contracts::demand::DemandRunPageV1=serde_json::from_slice(&operator_read.stdout).unwrap();
                    assert_eq!(verified.canonical_run_id,business_id);
                    assert_eq!(verified.parent_workflow_run_id.to_string(),parent_run_id);
                    assert_eq!(verified.page,output.page(&archive,DemandPageRequestV1 {offset,limit:1},&row.4).unwrap());
                }
                assert!(!read_demand_run(business_id,issuer_catalog,0,1,true).status.success());
                let mut forged=archive.clone();
                forged.normalized_hash="0".repeat(64);
                assert!(!read_page(&forged,DemandPageRequestV1 {offset:0,limit:1}).status.success());
                let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
                let children=events.iter().filter_map(|event|match &event.attributes {
                    Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref(),
                    _=>None,
                }).collect::<Vec<_>>();
                assert_eq!(children.len(),2);
                for child in children {
                    let handle=WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                        .workflow_id(child.workflow_id.clone()).run_id(child.run_id.clone()).build()
                        .bind_untyped(client.clone());
                    let history=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
                    let file=secret("dataforseo-demand-paid-history",std::str::from_utf8(&history).unwrap());
                    let result=Command::new(&dataforseo_bin).arg("--replay-fixture-history").arg(&file)
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
                        .env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
                        .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
                        .output().unwrap();
                    fs::remove_file(file).unwrap();
                    assert!(result.status.success(),"paid Demand SDK replay failed");
                    assert!(String::from_utf8_lossy(&result.stdout).contains("CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS"));
                }
                let op=&run.plan.nodes[0].operation;
                eprintln!("CI_GATE_A_OPERATION={}@{} evidence=real_paid_demand_sql_page_both_replays",op.id.as_str(),op.revision);
                grant.starter.close().await;
                continue;
            }
            if live.is_some() {
                let completed = timeout(Duration::from_secs(930),
                    parent.get_result(WorkflowGetResultOptions::default()))
                    .await.expect("authorized paid DataForSEO task timed out; do not resubmit")
                    .expect("authorized paid DataForSEO task failed; do not resubmit");
                let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
                assert_eq!(receipt.order, vec!["serp_search".into()]);
                let payload = &receipt.artifacts[&"serp_discovery".into()].payload;
                let discovery: DataForSeoGoogleOrganicSearchOutputV2 = serde_json::from_slice(payload).unwrap();
                assert_eq!(discovery.source_status, DataForSeoSourceStatusV1::SerpDiscoveryOnly);
                let original = dataforseo_contracts::decode_serp_original_request(
                    &run.owner_commands[&"serp_search".into()].command_bytes).unwrap();
                dataforseo_contracts::validate_serp_snapshot_discovery(&discovery,&original).unwrap();
                let cost = discovery.provider_reported_cost_usd_micros.expect("real provider cost");
                assert!(cost <= original.max_cost_usd_micros);
                let owner = &receipt.owner_results[&"serp_search".into()];
                let proof = &receipt.produced_evidence[&"serp_discovery".into()];
                assert_eq!(proof.child_workflow_id,child_id);
                let child = WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                    .workflow_id(child_id.clone()).run_id(child_run_id.clone()).build()
                    .bind_untyped(client.clone());
                let actual: operation_protocol::OwnerResultV1 = child.get_result(WorkflowGetResultOptions::default())
                    .await.expect("independent paid owner Child").to_value(&PayloadConverter::serde_json());
                assert_eq!(operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
                           operation_protocol::canonical_owner_result_hash(owner).unwrap());
                let row:(i64,i64,String,i64,Vec<u8>,Vec<u8>,Vec<u8>)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 WHERE admission_id=$1),
                            (SELECT count(*) FROM pipeline.dataforseo_paid_owner_posted_tasks_v2 WHERE admission_id=$1),
                            provider_task_id,actual_cost_usd_micros,provider_result_raw_bytes,output_bytes,receipt_bytes
                       FROM pipeline.dataforseo_paid_owner_receipts_v2 WHERE admission_id=$1"
                ).bind(admission_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!((row.0,row.1),(1,1));
                assert_eq!(row.2,discovery.provider_task_id);
                assert_eq!(u64::try_from(row.3).unwrap(),cost);
                assert_eq!(operation_protocol::owner_content_hash(&row.4),discovery.provider_response_hash);
                assert_eq!(&row.5,payload);
                assert_eq!(row.6,serde_json::to_vec(&actual).unwrap());
                // Both actual native Children replay without credentials or network.
                let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
                let children=events.iter().filter_map(|event|match &event.attributes {
                    Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref(),
                    _=>None,
                }).collect::<Vec<_>>();
                assert_eq!(children.len(),2);
                for child in children {
                    let handle=WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                        .workflow_id(child.workflow_id.clone()).run_id(child.run_id.clone()).build()
                        .bind_untyped(client.clone());
                    let history=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
                    let file=secret("dataforseo-paid-child-history",std::str::from_utf8(&history).unwrap());
                    let result=Command::new(&dataforseo_bin).arg("--replay-fixture-history").arg(&file)
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
                        .env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
                        .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
                        .output().unwrap();
                    fs::remove_file(file).unwrap();
                    assert!(result.status.success(),"paid DataForSEO SDK replay failed");
                    assert!(String::from_utf8_lossy(&result.stdout).contains("CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS"));
                }
                eprintln!("CI_GATE_A_OPERATION=dataforseo.google_organic.search@2 evidence=real_paid_native_sql_child_both_replays");
                // Separate Temporal Start; source authority is recovered from
                // the existing receipt/History, not an in-memory DAG edge.
                persist_snapshot(discovery,context,false,Some((business_id,admission_id,actual.dispatch_execution_key))).await;
                grant.starter.close().await;
                continue;
            }
            let failed = timeout(
                Duration::from_secs(75),
                parent.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .expect("paid budget rejection must terminate");
            assert!(
                failed.is_err(),
                "over-cap paid quote must not produce discovery"
            );
            let child = WorkflowExecutionInfo::builder()
                .namespace(temporal.namespace.clone())
                .workflow_id(child_id)
                .run_id(child_run_id)
                .build()
                .bind_untyped(client.clone());
            let history = child
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events()
                .await
                .unwrap();
            assert!(history.iter().any(|event| matches!(
                &event.attributes,
                Some(Attributes::ActivityTaskFailedEventAttributes(attrs))
                    if attrs.failure.as_ref().is_some_and(|failure|
                        failure.message.contains("dataforseo.paid.budget_denied"))
            )), "paid Activity History must contain the typed budget denial");
            let counts: (i64, i64, i64, i64) = sqlx::query_as(
                "SELECT
                   (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2
                    WHERE admission_id=$1),
                   (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2
                    WHERE admission_id=$1),
                   (SELECT count(*) FROM pipeline.dataforseo_paid_owner_posted_tasks_v2
                    WHERE admission_id=$1),
                   (SELECT count(*) FROM pipeline.dataforseo_paid_owner_receipts_v2
                    WHERE admission_id=$1)",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            assert_eq!(counts, (1, 0, 0, 0));
            assert_eq!(stub.count("POST ", "independent paid query"), 0);
            grant.starter.close().await;
            if demand {
                // Failed/foreign runs cannot become readable Demand receipts.
                for foreign in [false,true] {
                    let refused=read_demand_run(business_id,issuer_catalog,0,1,foreign);
                    assert!(!refused.status.success(),"failed/foreign Demand run must not expose rows");
                    let report:serde_json::Value=serde_json::from_slice(&refused.stdout).unwrap();
                    assert_eq!(report["code"],"run_unavailable_or_untrusted");
                    assert!(report.get("page").is_none());
                }
                eprintln!("CI_DATAFORSEO_DEMAND_USER_READ_DENIAL=PASS");
                // Both actual Children must replay from server Histories with
                // no database, provider credentials or reachable server.
                let events = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let children = events.iter().filter_map(|event| match &event.attributes {
                    Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a)) =>
                        a.workflow_execution.as_ref(),
                    _ => None,
                }).collect::<Vec<_>>();
                assert_eq!(children.len(), 2);
                for child in children {
                    let handle = WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                        .workflow_id(child.workflow_id.clone()).run_id(child.run_id.clone()).build()
                        .bind_untyped(client.clone());
                    let history = handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                        .to_json().await.unwrap();
                    let file = secret("dataforseo-demand-denied-history", std::str::from_utf8(&history).unwrap());
                    let result = Command::new(&dataforseo_bin).arg("--replay-fixture-history").arg(&file)
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
                        .env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
                        .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
                        .output().unwrap();
                    fs::remove_file(file).unwrap();
                    assert!(result.status.success(), "Demand denial SDK replay: {}",
                        String::from_utf8_lossy(&result.stderr));
                }
                let op = &run.plan.nodes[0].operation;
                eprintln!("CI_GATE_A_OPERATION={}@{} evidence=paid_budget_denial_native_history_both_replays_no_provider_call",
                    op.id.as_str(), op.revision);
            } else {
                eprintln!("CI_GATE_A_OPERATION=dataforseo.google_organic.search@2 evidence=paid_budget_denial_no_provider_call");
            }
            eprintln!("CI_DATAFORSEO_PAID_NATIVE_HISTORY_BUDGET_DENIAL=PASS");
            continue;
        }

        let make_locator = |child_run: String| {
            locators.request(
                "dataforseo-child",
                &serde_json::json!({
                    "admission_id": admission_id, "canonical_run_id": business_id,
                    "parent_workflow_id": parent_id, "parent_workflow_run_id": parent_run_id,
                    "child_workflow_id": child_id, "child_workflow_run_id": child_run,
                    "expires_in_seconds": 300
                })
                .to_string(),
            )
        };
        let request = make_locator(child_run_id.clone());
        let issuer = |path: &PathBuf, operator_tenant: &str| {
            Command::new(&dataforseo_bin)
                .arg("--issue-stub-admission")
                .arg(path)
                .env("ALEGRIA_ENABLE_DATAFORSEO_STUB_OPERATOR_V1", "true")
                .env("DATAFORSEO_OPERATOR_TRUSTED_BUILD_ID", &build_id)
                .env(
                    "DATAFORSEO_OPERATOR_DATABASE_URL_FILE",
                    &roles.operator_secret,
                )
                .env("DATAFORSEO_OPERATOR_TENANT_ID", operator_tenant)
                .env("DATAFORSEO_OPERATOR_TEMPORAL_URL", &temporal.temporal_url)
                .env(
                    "DATAFORSEO_OPERATOR_TEMPORAL_NAMESPACE",
                    &temporal.namespace,
                )
                .env_remove("DATABASE_URL")
                .output()
                .unwrap()
        };
        let forged = make_locator(Uuid::new_v4().to_string());
        assert!(
            !issuer(&forged, tenant).status.success(),
            "{case}: arbitrary server Child Run ID must not issue admission"
        );
        assert!(
            !issuer(&request, "foreign-unowned-tenant").status.success(),
            "{case}: cross-tenant issuer must not adopt owner authority"
        );
        let before: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.dataforseo_owner_admissions_v1 WHERE admission_id=$1",
        )
        .bind(admission_id)
        .fetch_one(&pg.pool)
        .await
        .unwrap();
        assert_eq!(before, 0, "{case}: rejected issuer never minted authority");
        let case_keyword = if case == "success" {
            "reliable owner task"
        } else {
            "ambiguous owner task"
        };
        assert_eq!(
            stub.count("POST ", case_keyword),
            0,
            "{case}: no HTTP POST without independent SQL admission"
        );
        let issued = issuer(&request, tenant);
        assert!(
            issued.status.success(),
            "{case}: independent operator: stdout={} stderr={}",
            String::from_utf8_lossy(&issued.stdout),
            String::from_utf8_lossy(&issued.stderr)
        );
        if case == "success" {
            // The accepted POST has already created an immutable task row
            // when the first GET arrives. Kill the real worker before an ACK.
            timeout(Duration::from_secs(70), async {
                loop {
                    if stub.count("GET ", "stub-serp-71") == 1 {
                        break;
                    }
                    sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("DataForSEO stub never attempted its first GET");
            let posted: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pipeline.dataforseo_owner_posted_tasks_v1
                 WHERE admission_id=$1 AND provider_task_id='stub-serp-71'",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            assert_eq!(
                posted, 1,
                "accepted POST task marker must commit before first GET"
            );
            let mut stopped = worker.0.take().unwrap();
            stopped
                .kill()
                .expect("kill physical DataForSEO worker during pending GET");
            stopped.wait().expect("reap killed DataForSEO worker");
            stub.allow_resume.store(true, Ordering::SeqCst);
            worker.0 = Some(start_worker());
            let completion = timeout(
                Duration::from_secs(110),
                parent.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .expect("DataForSEO GET-only restart did not complete")
            .expect("DataForSEO restarted Temporal parent failed");
            let receipt: OperationDagReceiptV1 =
                completion.to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.order.len(), 1);
            assert_eq!(receipt.owner_results.len(), 1);
            let payload = &receipt.artifacts[&"serp_discovery".into()].payload;
            let typed: DataForSeoGoogleOrganicSearchOutputV2 =
                serde_json::from_slice(payload).expect("real owner typed discovery output");
            assert_eq!(
                typed.source_status,
                DataForSeoSourceStatusV1::StubFixtureOnly
            );
            assert_eq!(typed.provider_task_id, "stub-serp-71");
            assert_eq!(typed.provider_reported_cost_usd_micros, Some(0));
            assert_eq!(typed.organic_results.len(), 1);
            let row: (i64, i64, i64, Vec<u8>, Vec<u8>) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.dataforseo_owner_attempts_v1
                         WHERE admission_id=$1),
                        (SELECT count(*) FROM pipeline.dataforseo_owner_posted_tasks_v1
                         WHERE admission_id=$1),
                        (SELECT count(*) FROM pipeline.dataforseo_owner_receipts_v1
                         WHERE admission_id=$1),
                        result_bytes,receipt_bytes
                   FROM pipeline.dataforseo_owner_receipts_v1 WHERE admission_id=$1",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            assert_eq!((row.0, row.1, row.2), (1, 1, 1));
            assert_eq!(
                &row.3, payload,
                "Temporal typed payload matches immutable SQL bytes"
            );
            let stored: operation_protocol::OwnerResultV1 = serde_json::from_slice(&row.4).unwrap();
            assert_eq!(stored.receipt_bytes, *payload);
            let owner_result = receipt.owner_results.values().next().unwrap();
            let proof = &receipt.produced_evidence[&"serp_discovery".into()];
            let child = client.get_workflow_handle::<UntypedWorkflow>(proof.child_workflow_id.clone());
            let actual: operation_protocol::OwnerResultV1 = child
                .get_result(WorkflowGetResultOptions::default())
                .await
                .expect("read native DataForSEO Child independently")
                .to_value(&PayloadConverter::serde_json());
            assert_eq!(
                operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
                operation_protocol::canonical_owner_result_hash(owner_result).unwrap()
            );
            assert_eq!(actual.receipt_bytes, stored.receipt_bytes);
            assert_eq!(stub.count("POST ", "reliable owner task"), 1);
            assert!(stub.count("GET ", "stub-serp-71") >= 2);
            eprintln!("CI_GATE_A_OPERATION=dataforseo.google_organic.search@2 evidence=stub_fixture_sql_child_readback_restart");
            eprintln!("CI_DATAFORSEO_NATIVE_TEMPORAL_SQL_HTTP_RESTART_GET_ONLY=PASS");

            // No provider fixture is eligible to become a canonical SERP snapshot.
            persist_snapshot(typed.clone(), context, false, None).await;
            let mut forged = typed;
            forged.source_status = DataForSeoSourceStatusV1::SerpDiscoveryOnly;
            persist_snapshot(forged, context, true, None).await;
        } else {
            let failed = timeout(
                Duration::from_secs(90),
                parent.get_result(WorkflowGetResultOptions::default()),
            )
            .await
            .expect("ambiguous DataForSEO POST must terminate");
            assert!(
                failed.is_err(),
                "lost POST ACK cannot mint a fake completed discovery"
            );
            let rows: (i64, i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.dataforseo_owner_attempts_v1
                         WHERE admission_id=$1),
                        (SELECT count(*) FROM pipeline.dataforseo_owner_posted_tasks_v1
                         WHERE admission_id=$1),
                        (SELECT count(*) FROM pipeline.dataforseo_owner_receipts_v1
                         WHERE admission_id=$1)",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            assert_eq!(
                rows,
                (1, 0, 0),
                "lost POST reply retains immutable uncertain claim"
            );
            // A newly launched Activity would observe 'uncertain', not
            // 'started': the database cannot authorize a second paid-like
            // POST even if a transport or Worker replays this exact command.
            let worker_pool =
                sqlx::PgPool::connect(&fs::read_to_string(&roles.worker_secret).unwrap())
                    .await
                    .expect("independently restricted worker SQL connection");
            let dispatch_key: String = sqlx::query_scalar(
                "SELECT dispatch_execution_key FROM pipeline.dataforseo_owner_admissions_v1
                 WHERE admission_id=$1",
            )
            .bind(admission_id)
            .fetch_one(&pg.pool)
            .await
            .unwrap();
            let claim: String =
                sqlx::query_scalar("SELECT pipeline.begin_dataforseo_owner_v1($1,$2,$3,$4)")
                    .bind(admission_id)
                    .bind(&run.owner_commands[&"serp_search".into()].command_bytes)
                    .bind(dispatch_key)
                    .bind(100_000_i64)
                    .fetch_one(&worker_pool)
                    .await
                    .unwrap();
            assert_eq!(
                claim, "uncertain",
                "exact re-entry must not mint a second POST"
            );
            worker_pool.close().await;
            assert_eq!(stub.count("POST ", "ambiguous owner task"), 1);
            eprintln!("CI_GATE_A_OPERATION=dataforseo.google_organic.search@2 evidence=stub_ambiguous_post_no_second_effect");
            eprintln!("CI_DATAFORSEO_NATIVE_AMBIGUOUS_POST_FAIL_CLOSED=PASS");
        }
    }

    // Exercise the real installed owner, not the legacy grant lane.
    // Zero configured budget guarantees denial before credentials or HTTP.
    if live.is_none() {
        let mut previous = worker.0.take().unwrap();
        previous.kill().unwrap();
        previous.wait().unwrap();
        for migration in [
            include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql"),
            include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql"),
            include_str!("../../../../../db/migrations/20261213_0007_dataforseo_installed_budget.sql"),
        ] {
            sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
        }
        let worker_dsn = fs::read_to_string(&paid_roles.worker_secret).unwrap();
        let worker_pool = sqlx::PgPool::connect(&worker_dsn).await.unwrap();
        let worker_role:String=sqlx::query_scalar("SELECT session_user::text").fetch_one(&worker_pool).await.unwrap();
        worker_pool.close().await;
        assert!(worker_role.starts_with("dfs_worker_") && worker_role.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'_'));
        let starter_role=format!("dfs_start_{}",Uuid::new_v4().simple());
        const PASSWORD:&str="disposable_installed_dataforseo_start";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {starter_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
             GRANT CONNECT ON DATABASE alegria TO {starter_role};
             GRANT USAGE ON SCHEMA pipeline TO {starter_role};
             GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO {starter_role};
             REVOKE EXECUTE ON FUNCTION pipeline.lookup_dataforseo_paid_owner_admission_v2(text,uuid,text,text,text,text,text,text,text,text,text,bigint) FROM {worker_role};
             GRANT EXECUTE ON FUNCTION pipeline.admit_dataforseo_installed_v1(uuid,text,bytea,text,bytea,bigint,bytea,text) TO {worker_role};"
        ))).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES($1::name,$2)")
            .bind(&starter_role).bind(tenant).execute(&pg.pool).await.unwrap();
        let starter_dsn=pg.database_url.replacen("postgres://postgres:postgres_password@",
            &format!("postgres://{starter_role}:{PASSWORD}@"),1);
        let starter=sqlx::PgPool::connect(&starter_dsn).await.unwrap();
        let context=format!("ci-research-installed-{}",Uuid::new_v4());
        sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code) VALUES($1,'US','tourist','BY')")
            .bind(&context).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
            .bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
            (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
            VALUES($1::name,$2,$3,'ci-research',1,ARRAY['dataforseo.competitor_domains.paid_task_post','dataforseo.backlinks_summary.paid_task_post'],524288,1,600)")
            .bind(&starter_role).bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
        worker.0=Some(Command::new(&dataforseo_bin)
            .env_remove("ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1")
            .env_remove("ALEGRIA_DATAFORSEO_LOCAL_LEGACY_ACCEPTANCE")
            .env("ALEGRIA_ENABLE_DATAFORSEO_PAID_OWNER_V2","true")
            .env("DATAFORSEO_OWNER_DATABASE_URL_FILE",&paid_roles.worker_secret)
            .env("DATAFORSEO_OWNER_TENANT_ID",tenant)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&catalog.0)
            .env("WORKER_BUILD_ID",&build_id)
            .env("TEMPORAL_URL",&temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE",&temporal.namespace)
            .env_remove("DATAFORSEO_AUTHORIZATION")
            .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
            .env_remove("DATABASE_URL").spawn().unwrap());
        use dataforseo_contracts::research::{
            BacklinkRankScaleV1,BacklinkStatusV1,BacklinkTargetV1,BacklinksSummaryRequestV1,
            CompetitorDomainsRequestV1,CompetitorItemTypeV1,
        };
        use temporalio_client::WorkflowExecutionInfo;
        for competitors in [true,false] {
            let id=Uuid::new_v4();
            let scope=operation_protocol::RunScope{tenant_id:tenant.into(),run_id:id.to_string()};
            let (run,_routes)=if competitors {
                let input=CompetitorDomainsRequestV1{schema_revision:1,scope:scope.clone(),
                    domain:"example.com".into(),location_code:2840,language_code:"en".into(),
                    item_types:vec![CompetitorItemTypeV1::Organic],limit:10,offset:0,max_rank_group:100,
                    exclude_top_domains:false,max_cost_usd_micros:20000};
                dataforseo_single_node_fixture::<DiscoverCompetitorDomainsV1>(
                    scope,serde_json::to_vec(&input).unwrap(),&build_id,"input","output")
            } else {
                let input=BacklinksSummaryRequestV1{schema_revision:1,scope:scope.clone(),
                    target:BacklinkTargetV1::Domain("example.com".into()),include_subdomains:true,
                    include_indirect_links:true,exclude_internal_backlinks:true,status:BacklinkStatusV1::Live,
                    rank_scale:BacklinkRankScaleV1::OneHundred,max_cost_usd_micros:20000};
                dataforseo_single_node_fixture::<ReadBacklinksSummaryV1>(
                    scope,serde_json::to_vec(&input).unwrap(),&build_id,"input","output")
            };
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(id).bind(&context).bind("ci-research").bind(serde_json::to_vec(&run).unwrap())
                .fetch_one(&starter).await.unwrap());
            let parent=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                    operation_dag_parent_workflow_id_v2(&id.to_string())).build()).await.unwrap();
            assert!(timeout(Duration::from_secs(75),parent.get_result(WorkflowGetResultOptions::default()))
                .await.expect("installed budget denial terminates").is_err());
            let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .into_events().await.unwrap();
            let children=events.iter().filter_map(|event|match &event.attributes{
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref(),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(children.len(),2,"one ValidateOnly and one effect Child");
            let mut denied=false;
            for child in children {
                let handle=WorkflowExecutionInfo::builder().namespace(temporal.namespace.clone())
                    .workflow_id(child.workflow_id.clone()).run_id(child.run_id.clone()).build()
                    .bind_untyped(client.clone());
                let history=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build());
                let events=history.into_events().await.unwrap();
                if child.workflow_id.starts_with("alegria-owner-operation-v2-") {
                    denied=events.iter().any(|event|matches!(&event.attributes,
                        Some(Attributes::ActivityTaskFailedEventAttributes(a)) if a.failure.as_ref()
                            .is_some_and(|f|
                                operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1::from_temporal_message(&f.message)
                                    .is_some_and(|d|d.code=="dataforseo.paid.budget_denied" && d.item_index.is_none()))));
                }
                let bytes=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
                let file=secret("dataforseo-installed-research-history",std::str::from_utf8(&bytes).unwrap());
                let replay=Command::new(&dataforseo_bin).arg("--replay-history").arg(&file)
                    .env_remove("DATAFORSEO_AUTHORIZATION")
                    .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE").env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
                    .env_remove("DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
                fs::remove_file(file).unwrap();
                assert!(replay.status.success(),"installed research replay: {}",String::from_utf8_lossy(&replay.stderr));
            }
            assert!(denied,"typed SQL budget denial in real Child History");
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1")
                .bind(id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,0,"budget denial precedes admission and provider");
            let op=&run.plan.nodes[0].operation;
            eprintln!("CI_GATE_A_OPERATION={}@{} evidence=paid_budget_denial_native_history_both_replays_no_provider_call",
                op.id.as_str(),op.revision);
            eprintln!("CI_GATE_A_OPERATION={}@{} evidence=typed_owner_diagnostic_readback",
                op.id.as_str(),op.revision);
            eprintln!("CI_TEMPORAL_DATAFORSEO_INSTALLED_RESEARCH=PASS competitors={competitors} typed_budget_denial both_replays zero_admissions");
        }
        starter.close().await;
    }
}
