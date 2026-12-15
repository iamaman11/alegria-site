//! Real paid DataForSEO execution using the existing immutable V2 SQL ledger.
//! No second effect authority, no fixture fallback, and no Temporal SDK here.
//! The caller must attest the exact server execution and independently issued
//! admission before invoking this core. No production route is enabled here.

use std::collections::BTreeMap;

use dataforseo_contracts::demand::{
    DemandArchiveRefV1, DemandFailureV1, DemandModeV1, DemandPageRequestV1, DemandPeriodV1,
    DemandResultPageV1,
};
use dataforseo_contracts::demand_wire::{DemandRead, DemandStoredEvidence, DemandTaskRequest};
use dataforseo_contracts::research_wire::ResearchTaskRequest;
use dataforseo_contracts::{
    verify_dataforseo_owner_invocation, DataForSeoGoogleOrganicSearchInputV2,
    DataForSeoGoogleOrganicSearchV2, OUTPUT_PORT,
};
use operation_protocol::{AdmittedArtifactV1, Operation, OwnerInvocationV1, OwnerResultV1, PortId};
use sqlx::PgPool;
use uuid::Uuid;

use super::paid_provider::{
    parse_get_response, parse_post_receipt, validated_output, CompletedTask, LiveDataForSeoHttp,
    PostedTask, PreparedStandardPost, StandardTariff, TaskRead,
};

const MAX_LEDGER_RECEIPT_BYTES: usize = 524288;

pub(super) use dataforseo_contracts::DataForSeoPaidFailureV1 as PaidFailure;

pub(super) fn paid_failure_from_sql(error: sqlx::Error) -> PaidFailure {
    match &error {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("AV001") => {
            PaidFailure::AdmissionDenied
        }
        sqlx::Error::Database(db) if db.code().as_deref() == Some("AV006") => {
            PaidFailure::BudgetDenied
        }
        sqlx::Error::Database(db) if db.code().as_deref() == Some("P0002") => PaidFailure::Pending,
        sqlx::Error::Io(_) | sqlx::Error::PoolClosed | sqlx::Error::PoolTimedOut => {
            PaidFailure::LedgerUnavailable
        }
        sqlx::Error::Database(db)
            if db.code().is_some_and(|code| {
                code.starts_with("08")
                    || matches!(
                        code.as_ref(),
                        "40001" | "40003" | "40P01" | "55P03" | "57P01" | "57P02" | "57P03"
                    )
            }) =>
        {
            PaidFailure::LedgerUnavailable
        }
        _ => PaidFailure::EvidenceInvalid,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Claim {
    Started,
    Posted,
    Confirmed,
    Unknown,
}

impl Claim {
    fn decode(value: &str) -> Result<Self, PaidFailure> {
        match value {
            "started" => Ok(Self::Started),
            "posted" => Ok(Self::Posted),
            "confirmed" => Ok(Self::Confirmed),
            "uncertain" => Ok(Self::Unknown),
            _ => Err(PaidFailure::EvidenceInvalid),
        }
    }
}

#[derive(sqlx::FromRow)]
#[cfg_attr(test, derive(Clone))]
struct StoredEvidence {
    task_id: String,
    post_raw: Vec<u8>,
    post_cost: i64,
    result_raw: Option<Vec<u8>>,
    output_bytes: Option<Vec<u8>>,
    receipt_bytes: Option<Vec<u8>>,
    actual_cost: Option<i64>,
}

enum VerifiedEvidence {
    Posted(PostedTask),
    Confirmed(OwnerResultV1),
}

fn result_from_provider(
    input: &DataForSeoGoogleOrganicSearchInputV2,
    dispatch_key: &str,
    post: &PostedTask,
    complete: &CompletedTask,
) -> Result<(OwnerResultV1, i64), PaidFailure> {
    let output =
        validated_output(input, post, complete).map_err(|_| PaidFailure::EvidenceInvalid)?;
    let cost = output
        .provider_reported_cost_usd_micros
        .and_then(|amount| i64::try_from(amount).ok())
        .ok_or(PaidFailure::EvidenceInvalid)?;
    let payload = serde_json::to_vec(&output).map_err(|_| PaidFailure::EvidenceInvalid)?;
    let port = PortId::from(OUTPUT_PORT);
    let result = OwnerResultV1 {
        dispatch_execution_key: dispatch_key.to_owned(),
        outputs: BTreeMap::from([(
            port.clone(),
            AdmittedArtifactV1 {
                schema: DataForSeoGoogleOrganicSearchV2::contract().outputs[&port].clone(),
                scope: input.scope.clone(),
                provenance: format!("dataforseo:paid-serp-discovery:{dispatch_key}"),
                payload: payload.clone(),
            },
        )]),
        receipt_bytes: payload,
    };
    if serde_json::to_vec(&result)
        .map_err(|_| PaidFailure::EvidenceInvalid)?
        .len()
        > MAX_LEDGER_RECEIPT_BYTES
    {
        return Err(PaidFailure::EvidenceInvalid);
    }
    Ok((result, cost))
}

enum PaidQuery<'a> {
    Serp(&'a DataForSeoGoogleOrganicSearchInputV2),
    Demand(&'a DemandTaskRequest),
    Research(&'a ResearchTaskRequest),
}

enum PreparedQuery<'a> {
    Serp(PreparedStandardPost<'a>),
    Demand {
        request: &'a DemandTaskRequest,
        quote: u64,
    },
    Research {
        request: &'a ResearchTaskRequest,
        quote: u64,
    },
}

impl<'a> PaidQuery<'a> {
    fn cap(&self) -> u64 {
        match self {
            Self::Serp(input) => input.max_cost_usd_micros,
            Self::Demand(request) => request.max_cost_usd_micros(),
            Self::Research(request) => request.max_cost_usd_micros(),
        }
    }

    fn prepare(
        &self,
        tariff: StandardTariff,
        demand_quote: Option<(&DemandPeriodV1, u64)>,
        research_quote: Option<u64>,
        max_request_usd_micros: u64,
    ) -> Result<PreparedQuery<'a>, PaidFailure> {
        // Apply the operator cap to the full declared exposure before a new
        // SQL claim. Existing receipts and GET-only recovery remain available.
        if !(1..=max_request_usd_micros).contains(&self.cap()) {
            return Err(PaidFailure::BudgetDenied);
        }
        match self {
            Self::Serp(input) => PreparedStandardPost::prepare(input, tariff)
                .map(PreparedQuery::Serp)
                .map_err(|_| PaidFailure::BudgetDenied),
            Self::Demand(request) => {
                let (available, quote) = demand_quote.ok_or(PaidFailure::BudgetDenied)?;
                request
                    .authorize_quote(available, quote)
                    .map_err(|_| PaidFailure::BudgetDenied)?;
                Ok(PreparedQuery::Demand { request, quote })
            }
            Self::Research(request) => {
                let quote = research_quote.ok_or(PaidFailure::BudgetDenied)?;
                request
                    .prepare(request.scope(), quote)
                    .map_err(|_| PaidFailure::BudgetDenied)?;
                Ok(PreparedQuery::Research { request, quote })
            }
        }
    }

    fn parse_post(&self, raw: &[u8]) -> Result<PostedTask, PaidFailure> {
        match self {
            Self::Serp(input) => {
                parse_post_receipt(raw, input).map_err(|_| PaidFailure::EvidenceInvalid)
            }
            Self::Demand(request) => {
                let receipt = request
                    .parse_post(raw)
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                Ok(PostedTask {
                    task_id: receipt.task_id().to_string(),
                    raw_bytes: raw.to_vec(),
                    reported_cost_usd_micros: receipt.cost_usd_micros(),
                })
            }
            Self::Research(request) => {
                let output = request
                    .decode(raw, request.scope())
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                let evidence = output.evidence();
                Ok(PostedTask {
                    task_id: evidence.provider_task_id.to_string(),
                    raw_bytes: raw.to_vec(),
                    reported_cost_usd_micros: evidence.provider_reported_cost_usd_micros,
                })
            }
        }
    }

    fn complete(
        &self,
        admission: Uuid,
        dispatch: &str,
        post: &PostedTask,
        raw: &[u8],
    ) -> Result<Option<(OwnerResultV1, i64)>, PaidFailure> {
        match self {
            Self::Serp(input) => match parse_get_response(raw, &post.task_id, input)
                .map_err(|_| PaidFailure::EvidenceInvalid)?
            {
                TaskRead::Pending => Ok(None),
                TaskRead::Completed(complete) => {
                    result_from_provider(input, dispatch, post, &complete).map(Some)
                }
            },
            Self::Demand(request) => {
                let receipt = request
                    .parse_post(&post.raw_bytes)
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                let result = request
                    .parse_completion(&receipt, &post.raw_bytes, raw)
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                let DemandRead::Completed(output) = result else {
                    return Ok(None);
                };
                let (payload, cost) = output
                    .archive_payload(admission, dispatch, raw)
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                let result = request.owner_result(dispatch, payload);
                Ok(Some((
                    result,
                    i64::try_from(cost).map_err(|_| PaidFailure::EvidenceInvalid)?,
                )))
            }
            Self::Research(request) => {
                if raw != post.raw_bytes.as_slice() {
                    return Err(PaidFailure::EvidenceInvalid);
                }
                let output = request
                    .decode(raw, request.scope())
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                let evidence = output.evidence();
                if evidence.provider_task_id.to_string() != post.task_id
                    || evidence.provider_reported_cost_usd_micros != post.reported_cost_usd_micros
                {
                    return Err(PaidFailure::EvidenceInvalid);
                }
                let result = request
                    .owner_result(admission, dispatch, raw)
                    .map_err(|_| PaidFailure::EvidenceInvalid)?;
                Ok(Some((
                    result,
                    i64::try_from(post.reported_cost_usd_micros)
                        .map_err(|_| PaidFailure::EvidenceInvalid)?,
                )))
            }
        }
    }
}

fn verify_paid_evidence(
    query: &PaidQuery<'_>,
    admission: Uuid,
    dispatch_key: &str,
    evidence: StoredEvidence,
) -> Result<VerifiedEvidence, PaidFailure> {
    let post = query.parse_post(&evidence.post_raw)?;
    if post.task_id != evidence.task_id
        || i64::try_from(post.reported_cost_usd_micros).ok() != Some(evidence.post_cost)
    {
        return Err(PaidFailure::EvidenceInvalid);
    }
    match (
        evidence.result_raw,
        evidence.output_bytes,
        evidence.receipt_bytes,
        evidence.actual_cost,
    ) {
        (None, None, None, None) => Ok(VerifiedEvidence::Posted(post)),
        (Some(raw), Some(output), Some(receipt), Some(cost)) => {
            let (result, reconstructed_cost) = query
                .complete(admission, dispatch_key, &post, &raw)?
                .ok_or(PaidFailure::EvidenceInvalid)?;
            if reconstructed_cost != cost
                || result.receipt_bytes != output
                || serde_json::to_vec(&result).map_err(|_| PaidFailure::EvidenceInvalid)? != receipt
            {
                return Err(PaidFailure::EvidenceInvalid);
            }
            Ok(VerifiedEvidence::Confirmed(result))
        }
        _ => Err(PaidFailure::EvidenceInvalid),
    }
}

#[cfg(test)]
fn verify_evidence(
    input: &DataForSeoGoogleOrganicSearchInputV2,
    dispatch_key: &str,
    evidence: StoredEvidence,
) -> Result<VerifiedEvidence, PaidFailure> {
    verify_paid_evidence(&PaidQuery::Serp(input), Uuid::nil(), dispatch_key, evidence)
}

/// Read-only access through the existing function-only SQL evidence boundary.
/// No provider, tariff, effect claim or mutable storage is reachable here.
pub(super) async fn read_demand_page(
    pool: &PgPool,
    invocation: &OwnerInvocationV1,
    archive: &DemandArchiveRefV1,
    page: DemandPageRequestV1,
) -> Result<DemandResultPageV1, DemandFailureV1> {
    use dataforseo_contracts::demand::MAX_DEMAND_READ_PAGE_ROWS;

    let request = DemandTaskRequest::from_invocation(invocation)?;
    if archive.dispatch_execution_key != invocation.checked_dispatch.execution_key
        || archive.admission_id.is_nil()
    {
        return Err(DemandFailureV1::Evidence);
    }
    if !(1..=MAX_DEMAND_READ_PAGE_ROWS).contains(&page.limit) {
        return Err(DemandFailureV1::Page);
    }
    let stored = read_stored_evidence(pool, archive.admission_id, invocation)
        .await?
        .ok_or(PaidFailure::Pending)?;
    verify_demand_page(&request, archive, page, stored)
}

fn verify_demand_page(
    request: &DemandTaskRequest,
    archive: &DemandArchiveRefV1,
    page: DemandPageRequestV1,
    stored: StoredEvidence,
) -> Result<DemandResultPageV1, DemandFailureV1> {
    request.verify_stored_page(
        archive,
        page,
        DemandStoredEvidence {
            task_id: &stored.task_id,
            post_raw: &stored.post_raw,
            post_cost: stored.post_cost,
            result_raw: stored.result_raw.as_deref(),
            output_bytes: stored.output_bytes.as_deref(),
            receipt_bytes: stored.receipt_bytes.as_deref(),
            actual_cost: stored.actual_cost,
        },
    )
}

async fn read_stored_evidence(
    pool: &PgPool,
    admission: Uuid,
    invocation: &OwnerInvocationV1,
) -> Result<Option<StoredEvidence>, PaidFailure> {
    sqlx::query_as::<_, StoredEvidence>(
        "SELECT * FROM pipeline.read_dataforseo_paid_evidence_v2($1,$2,$3)",
    )
    .bind(admission)
    .bind(&invocation.command_bytes)
    .bind(&invocation.checked_dispatch.execution_key)
    .fetch_optional(pool)
    .await
    .map_err(paid_failure_from_sql)
}

pub(super) struct DemandSettings {
    pub available: DemandPeriodV1,
    pub standard_quote: Option<u64>,
    pub live_quote: Option<u64>,
}

pub(super) struct PaidRuntime {
    pool: PgPool,
    provider: LiveDataForSeoHttp,
    tariff: StandardTariff,
    max_request_usd_micros: u64,
    demand: Option<DemandSettings>,
}

impl PaidRuntime {
    pub(super) fn new(
        pool: PgPool,
        provider: LiveDataForSeoHttp,
        tariff: StandardTariff,
        max_request_usd_micros: u64,
        demand: Option<DemandSettings>,
    ) -> Self {
        Self {
            pool,
            provider,
            tariff,
            max_request_usd_micros,
            demand,
        }
    }

    async fn evidence(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
        query: &PaidQuery<'_>,
    ) -> Result<Option<VerifiedEvidence>, PaidFailure> {
        let row = read_stored_evidence(&self.pool, admission, invocation).await?;
        row.map(|row| {
            verify_paid_evidence(
                query,
                admission,
                &invocation.checked_dispatch.execution_key,
                row,
            )
        })
        .transpose()
    }

    async fn begin(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
        cap: u64,
    ) -> Result<Claim, PaidFailure> {
        let mut tx = self.pool.begin().await.map_err(paid_failure_from_sql)?;
        let state: String =
            sqlx::query_scalar("SELECT pipeline.begin_dataforseo_paid_owner_v2($1,$2,$3,$4)")
                .bind(admission)
                .bind(&invocation.command_bytes)
                .bind(&invocation.checked_dispatch.execution_key)
                .bind(i64::try_from(cap).map_err(|_| PaidFailure::BudgetDenied)?)
                .fetch_one(&mut *tx)
                .await
                .map_err(paid_failure_from_sql)?;
        // A failed/ambiguous COMMIT may leave an unknown attempt, but cannot
        // supply a send permit. A replay must read the same durable ledger.
        tx.commit().await.map_err(paid_failure_from_sql)?;
        Claim::decode(&state)
    }

    pub(super) async fn execute(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, PaidFailure> {
        let input = verify_dataforseo_owner_invocation(invocation)
            .map_err(|_| PaidFailure::AdmissionDenied)?;
        self.execute_query(admission, invocation, PaidQuery::Serp(&input), None, None)
            .await
    }

    // The operator and Temporal adapter must still verify the real History
    // and exact independently issued admission. No demand route is exported yet.
    pub(super) async fn execute_demand(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, PaidFailure> {
        let request = DemandTaskRequest::from_invocation(invocation)
            .map_err(|_| PaidFailure::AdmissionDenied)?;
        self.execute_query(
            admission,
            invocation,
            PaidQuery::Demand(&request),
            self.demand.as_ref().and_then(|settings| {
                let quote = match request.mode() {
                    DemandModeV1::Standard => settings.standard_quote,
                    DemandModeV1::Live => settings.live_quote,
                };
                quote.map(|quote| (&settings.available, quote))
            }),
            None,
        )
        .await
    }

    // Only the installed History-admitted caller may invoke this route.
    // The existing SQL ledger must recognize the exact research operation.
    pub(super) async fn execute_research(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
        quote: Option<u64>,
    ) -> Result<OwnerResultV1, PaidFailure> {
        let request = ResearchTaskRequest::from_invocation(invocation)
            .map_err(|_| PaidFailure::AdmissionDenied)?;
        self.execute_query(
            admission,
            invocation,
            PaidQuery::Research(&request),
            None,
            quote,
        )
        .await
    }

    async fn execute_query(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
        query: PaidQuery<'_>,
        demand_quote: Option<(&DemandPeriodV1, u64)>,
        research_quote: Option<u64>,
    ) -> Result<OwnerResultV1, PaidFailure> {
        // Read old evidence before quoting a NEW POST. Changing a tariff
        // cannot invalidate an already confirmed result or require a resend.
        if let Some(evidence) = self.evidence(admission, invocation, &query).await? {
            return self.resume(admission, invocation, &query, evidence).await;
        }
        let prepared = query.prepare(
            self.tariff,
            demand_quote,
            research_quote,
            self.max_request_usd_micros,
        )?;
        match self.begin(admission, invocation, query.cap()).await? {
            Claim::Unknown => Err(PaidFailure::OutcomeUnknown),
            Claim::Posted | Claim::Confirmed => {
                let evidence = self
                    .evidence(admission, invocation, &query)
                    .await?
                    .ok_or(PaidFailure::EvidenceInvalid)?;
                self.resume(admission, invocation, &query, evidence).await
            }
            Claim::Started => {
                // Only this committed state grants one POST. No retry loop
                // and no fixture substitution if the response is ambiguous.
                let post = match prepared {
                    PreparedQuery::Serp(prepared) => self.provider.post_once(&prepared).await,
                    PreparedQuery::Demand { request, quote } => {
                        self.provider.post_demand_once(request, quote).await
                    }
                    PreparedQuery::Research { request, quote } => {
                        self.provider.post_research_once(request, quote).await
                    }
                }
                .map_err(|_| PaidFailure::OutcomeUnknown)?;
                let recorded: bool = sqlx::query_scalar(
                    "SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)",
                )
                .bind(admission)
                .bind(&invocation.command_bytes)
                .bind(&invocation.checked_dispatch.execution_key)
                .bind(&post.task_id)
                .bind(&post.raw_bytes)
                .bind(
                    i64::try_from(post.reported_cost_usd_micros)
                        .map_err(|_| PaidFailure::OutcomeUnknown)?,
                )
                .fetch_one(&self.pool)
                .await
                .map_err(|_| PaidFailure::OutcomeUnknown)?;
                if !recorded {
                    return Err(PaidFailure::OutcomeUnknown);
                }
                self.resume(
                    admission,
                    invocation,
                    &query,
                    VerifiedEvidence::Posted(post),
                )
                .await
            }
        }
    }

    async fn resume(
        &self,
        admission: Uuid,
        invocation: &OwnerInvocationV1,
        query: &PaidQuery<'_>,
        evidence: VerifiedEvidence,
    ) -> Result<OwnerResultV1, PaidFailure> {
        let post = match evidence {
            VerifiedEvidence::Confirmed(result) => return Ok(result),
            VerifiedEvidence::Posted(post) => post,
        };
        // GET is the documented non-billed continuation of an already
        // posted task. A pending result is explicit, never a fake receipt.
        let raw = match query {
            PaidQuery::Serp(input) => match self.provider.get_posted(&post.task_id, input).await {
                Ok(TaskRead::Completed(complete)) => Ok(complete.raw_bytes),
                Ok(TaskRead::Pending) => return Err(PaidFailure::Pending),
                Err(error) => Err(error),
            },
            PaidQuery::Demand(request) if request.mode() == DemandModeV1::Live => {
                // A Live POST already contains the entire result. Never GET
                // or resend; recover solely from the immutable saved bytes.
                Ok(post.raw_bytes.clone())
            }
            PaidQuery::Demand(request) => self.provider.get_demand_posted(request, &post).await,
            PaidQuery::Research(_) => Ok(post.raw_bytes.clone()),
        };
        let raw = match raw {
            Ok(raw) => raw,
            Err(error) if super::retryable_posted_get(&error) => {
                return Err(PaidFailure::ReadUnavailable);
            }
            Err(_) => return Err(PaidFailure::EvidenceInvalid),
        };
        let dispatch = &invocation.checked_dispatch.execution_key;
        let (result, cost) = query
            .complete(admission, dispatch, &post, &raw)?
            .ok_or(PaidFailure::Pending)?;
        let encoded = serde_json::to_vec(&result).map_err(|_| PaidFailure::EvidenceInvalid)?;
        if encoded.len() > MAX_LEDGER_RECEIPT_BYTES {
            return Err(PaidFailure::EvidenceInvalid);
        }
        let confirmed = sqlx::query_scalar::<_, bool>(
            "SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(admission)
        .bind(&invocation.command_bytes)
        .bind(dispatch)
        .bind(&post.task_id)
        .bind(&raw)
        .bind(&result.receipt_bytes)
        .bind(&encoded)
        .bind(cost)
        .fetch_one(&self.pool)
        .await;
        if matches!(confirmed, Ok(true)) {
            return Ok(result);
        }
        // A lost response or competing GET may already have finalized the
        // receipt. Read and reconstruct it; do not make a new provider call.
        if let Some(VerifiedEvidence::Confirmed(saved)) =
            self.evidence(admission, invocation, query).await?
        {
            return Ok(saved);
        }
        match confirmed {
            Err(error) => Err(paid_failure_from_sql(error)),
            _ => Err(PaidFailure::EvidenceInvalid),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dataforseo_contracts::{
        serp_target::{DesktopOs, SerpTarget},
        SCHEMA_REVISION, SERP_SCHEMA_REVISION,
    };
    use operation_protocol::RunScope;

    fn input() -> DataForSeoGoogleOrganicSearchInputV2 {
        DataForSeoGoogleOrganicSearchInputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            scope: RunScope {
                tenant_id: "fixture".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            keyword: "visa requirements".into(),
            language_code: "en".into(),
            location_code: 2840,
            depth: 10,
            target: SerpTarget::Desktop(DesktopOs::Windows),
            max_cost_usd_micros: 600,
        }
    }

    #[test]
    fn operator_limit_bounds_the_declared_request_before_claim() {
        let input = input();
        let query = PaidQuery::Serp(&input);
        let tariff = StandardTariff {
            normal_page_ceiling_usd_micros: 600,
        };
        for limit in [0, 599] {
            assert!(matches!(
                query.prepare(tariff, None, None, limit),
                Err(PaidFailure::BudgetDenied)
            ));
        }
        assert!(query.prepare(tariff, None, None, 600).is_ok());
        let expensive = StandardTariff {
            normal_page_ceiling_usd_micros: 601,
        };
        assert!(matches!(
            query.prepare(expensive, None, None, 601),
            Err(PaidFailure::BudgetDenied)
        ));
    }

    fn posted() -> StoredEvidence {
        StoredEvidence {
            task_id: "fixture-paid-task".into(),
            post_raw: br#"{"status_code":20000,"tasks":[{"status_code":20100,"id":"fixture-paid-task","cost":0.0006,"data":{"keyword":"visa requirements","language_code":"en","location_code":2840,"depth":10,"device":"desktop","os":"windows"}}]}"#.to_vec(),
            post_cost: 600,
            result_raw: None,
            output_bytes: None,
            receipt_bytes: None,
            actual_cost: None,
        }
    }

    fn demand_request(ideas: bool, mode: DemandModeV1) -> DemandTaskRequest {
        use dataforseo_contracts::demand::{
            DemandMonthV1, DemandTargetV1, KeywordIdeasRequestV1, KeywordMetricsRequestV1,
        };

        let scope = input().scope;
        let target = DemandTargetV1 {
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
                    month: 2,
                },
            },
            max_cost_usd_micros: 100_000,
            mode,
        };
        if ideas {
            DemandTaskRequest::ideas(
                KeywordIdeasRequestV1 {
                    schema_revision: SCHEMA_REVISION,
                    target,
                    seed_keywords: vec!["seed".into()],
                },
                &scope,
            )
            .unwrap()
        } else {
            DemandTaskRequest::metrics(
                KeywordMetricsRequestV1 {
                    schema_revision: SCHEMA_REVISION,
                    target,
                    keywords: vec!["one".into(), "two".into(), "missing".into()],
                },
                &scope,
            )
            .unwrap()
        }
    }

    // Explicit provider-shaped fixtures only. The production runtime has no
    // injected endpoint, credential fallback or way to select this transport.
    fn demand_response(request: &DemandTaskRequest, post: bool) -> Vec<u8> {
        let body = request.post_body().unwrap();
        let fields = std::str::from_utf8(&body)
            .unwrap()
            .strip_prefix("[{")
            .unwrap()
            .strip_suffix("}]")
            .unwrap();
        let function = request.post_path().split('/').rev().nth(1).unwrap();
        let live = request.mode() == DemandModeV1::Live;
        let standard_post = post && !live;
        let template = r#"{"status_code":20000,"tasks":[{"id":"123e4567-e89b-42d3-a456-426614174001","status_code":STATUS,"cost":COST,"path":["v3","keywords_data","google_ads","FUNCTION","METHOD"SUFFIX],"data":{"api":"keywords_data","function":"FUNCTION","se":"google_ads",FIELDS},"result_count":COUNT,"result":ROWS}]}"#;
        template
            .replace("FUNCTION", function)
            .replace("FIELDS", fields)
            .replace(
                "METHOD",
                if live {
                    "live"
                } else if post {
                    "task_post"
                } else {
                    "task_get"
                },
            )
            .replace(
                "SUFFIX",
                if post || live {
                    ""
                } else {
                    r#","123e4567-e89b-42d3-a456-426614174001""#
                },
            )
            .replace("STATUS", if standard_post { "20100" } else { "20000" })
            .replace(
                "COST",
                if live {
                    "0.09"
                } else if post {
                    "0.06"
                } else {
                    "0"
                },
            )
            .replace("COUNT", if standard_post { "0" } else { "2" })
            .replace(
                "ROWS",
                if standard_post {
                    "null"
                } else {
                    r#"[{"keyword":"one","search_partners":false,"search_volume":0},{"keyword":"two","search_partners":false,"search_volume":null}]"#
                },
            )
            .into_bytes()
    }

    #[test]
    fn demand_confirmed_receipt_and_paged_readback_share_exact_provider_bytes() {
        let admission = Uuid::parse_str("123e4567-e89b-42d3-a456-426614174002").unwrap();
        let dispatch = "a".repeat(64);
        for (ideas, mode) in [
            (true, DemandModeV1::Standard),
            (false, DemandModeV1::Standard),
            (true, DemandModeV1::Live),
            (false, DemandModeV1::Live),
        ] {
            let request = demand_request(ideas, mode);
            let query = PaidQuery::Demand(&request);
            let post_raw = demand_response(&request, true);
            let raw = demand_response(&request, false);
            let post = query.parse_post(&post_raw).unwrap();
            let (result, cost) = query
                .complete(admission, &dispatch, &post, &raw)
                .unwrap()
                .unwrap();
            assert_eq!(
                cost,
                if mode == DemandModeV1::Live {
                    90_000
                } else {
                    60_000
                }
            );
            let parsed_post = request.parse_post(&post_raw).unwrap();
            let DemandRead::Completed(output) = request
                .parse_completion(&parsed_post, &post_raw, &raw)
                .unwrap()
            else {
                panic!("expected Demand completion");
            };
            let archive = output
                .archive_reference(admission, &dispatch, &raw)
                .unwrap();
            assert_eq!(
                request
                    .archive_from_owner_result(&dispatch, &result)
                    .unwrap(),
                archive
            );
            assert!(request
                .archive_from_owner_result(&"b".repeat(64), &result)
                .is_err());
            let stored = StoredEvidence {
                task_id: post.task_id,
                post_raw,
                post_cost: cost,
                result_raw: Some(raw),
                output_bytes: Some(result.receipt_bytes.clone()),
                receipt_bytes: Some(serde_json::to_vec(&result).unwrap()),
                actual_cost: Some(cost),
            };
            let VerifiedEvidence::Confirmed(replayed) =
                verify_paid_evidence(&query, admission, &dispatch, stored.clone()).unwrap()
            else {
                panic!("expected confirmed Demand");
            };
            assert_eq!(replayed.receipt_bytes, result.receipt_bytes);
            let read = |offset, limit, stored| {
                verify_demand_page(
                    &request,
                    &archive,
                    DemandPageRequestV1 { offset, limit },
                    stored,
                )
            };
            for offset in 0..=2 {
                let page = match read(offset, 1, stored.clone()).unwrap() {
                    DemandResultPageV1::Ideas {
                        page,
                        seed_keywords,
                    } => {
                        assert!(ideas);
                        assert_eq!(seed_keywords, vec!["seed"]);
                        page
                    }
                    DemandResultPageV1::Metrics {
                        page,
                        unreturned_keywords,
                        ..
                    } => {
                        assert!(!ideas);
                        assert_eq!(unreturned_keywords, vec!["missing"]);
                        page
                    }
                };
                assert_eq!(page.offset, offset);
                assert_eq!(page.next_offset, (offset == 0).then_some(1));
                if offset < 2 {
                    assert_eq!(page.rows.len(), 1);
                    assert_eq!(
                        page.rows[0].estimated_monthly_searches,
                        if offset == 0 { Some(0) } else { None }
                    );
                } else {
                    assert!(page.rows.is_empty());
                }
            }
            assert!(read(3, 1, stored.clone()).is_err());
            assert!(read(0, 0, stored.clone()).is_err());
            let mut forged = stored.clone();
            forged.actual_cost = Some(cost - 1);
            assert!(read(0, 1, forged).is_err());
            let mut forged = stored.clone();
            forged.receipt_bytes = Some(b"wrong receipt".to_vec());
            assert!(read(0, 1, forged).is_err());
            let mut partial = stored.clone();
            partial.receipt_bytes = None;
            assert_eq!(read(0, 1, partial), Err(DemandFailureV1::Evidence));
            let mut posted = stored;
            posted.result_raw = None;
            posted.output_bytes = None;
            posted.receipt_bytes = None;
            posted.actual_cost = None;
            assert_eq!(read(0, 1, posted.clone()), Err(PaidFailure::Pending.into()));
            // The durable POST exists but the final receipt does not. A
            // Live restart must be able to complete locally, byte-for-byte.
            if mode == DemandModeV1::Live {
                let VerifiedEvidence::Posted(saved) =
                    verify_paid_evidence(&query, admission, &dispatch, posted).unwrap()
                else {
                    panic!("expected immutable Live POST evidence");
                };
                let (recovered, recovered_cost) = query
                    .complete(admission, &dispatch, &saved, &saved.raw_bytes)
                    .unwrap()
                    .unwrap();
                assert_eq!(recovered_cost, cost);
                assert_eq!(recovered.receipt_bytes, result.receipt_bytes);
                assert!(query
                    .complete(admission, &dispatch, &saved, b"wrong Live response")
                    .is_err());
            }
        }
    }

    #[test]
    fn research_live_replay_checks_exact_post_and_confirmed_receipt() {
        use dataforseo_contracts::research::{
            BacklinkRankScaleV1, BacklinkStatusV1, BacklinkTargetV1, BacklinksSummaryRequestV1,
        };

        let request = ResearchTaskRequest::Backlinks(BacklinksSummaryRequestV1 {
            schema_revision: SCHEMA_REVISION,
            scope: input().scope,
            target: BacklinkTargetV1::Domain("example.com".into()),
            include_subdomains: true,
            include_indirect_links: true,
            exclude_internal_backlinks: true,
            status: BacklinkStatusV1::Live,
            rank_scale: BacklinkRankScaleV1::OneHundred,
            max_cost_usd_micros: 100_000,
        });
        let body = request.prepare(request.scope(), 100_000).unwrap();
        let data = std::str::from_utf8(&body)
            .unwrap()
            .strip_prefix('[')
            .unwrap()
            .strip_suffix(']')
            .unwrap();
        let raw = format!(
            r#"{{"status_code":20000,"tasks":[{{"id":"123e4567-e89b-42d3-a456-426614174001","status_code":20000,"cost":0.02,"result_count":1,"path":["v3","backlinks","summary","live"],"data":{data},"result":[{{"target":"example.com","rank":70,"backlinks":5}}]}}]}}"#
        )
        .into_bytes();
        let query = PaidQuery::Research(&request);
        let admission = Uuid::nil();
        let dispatch = "a".repeat(64);
        let post = query.parse_post(&raw).unwrap();
        let mut stored = StoredEvidence {
            task_id: post.task_id.clone(),
            post_raw: raw.clone(),
            post_cost: 20_000,
            result_raw: None,
            output_bytes: None,
            receipt_bytes: None,
            actual_cost: None,
        };
        let VerifiedEvidence::Posted(saved) =
            verify_paid_evidence(&query, admission, &dispatch, stored.clone()).unwrap()
        else {
            panic!("expected immutable research POST");
        };
        let (result, cost) = query
            .complete(admission, &dispatch, &saved, &saved.raw_bytes)
            .unwrap()
            .unwrap();
        assert_eq!(cost, 20_000);
        stored.result_raw = Some(raw.clone());
        stored.output_bytes = Some(result.receipt_bytes.clone());
        stored.receipt_bytes = Some(serde_json::to_vec(&result).unwrap());
        stored.actual_cost = Some(cost);
        let VerifiedEvidence::Confirmed(replayed) =
            verify_paid_evidence(&query, admission, &dispatch, stored.clone()).unwrap()
        else {
            panic!("expected confirmed research");
        };
        assert_eq!(replayed.receipt_bytes, result.receipt_bytes);
        let mut tampered = stored.clone();
        let mut altered = raw;
        altered.push(b' ');
        tampered.result_raw = Some(altered);
        assert!(verify_paid_evidence(&query, admission, &dispatch, tampered).is_err());
        stored.actual_cost = Some(cost + 1);
        assert!(verify_paid_evidence(&query, admission, &dispatch, stored).is_err());
    }

    #[test]
    fn exact_claim_states_cannot_promote_unknown() {
        assert_eq!(Claim::decode("started").unwrap(), Claim::Started);
        assert_eq!(Claim::decode("uncertain").unwrap(), Claim::Unknown);
        assert!(Claim::decode("unknown").is_err());
        assert!(!PaidFailure::OutcomeUnknown.retryable());
        assert!(PaidFailure::Pending.retryable());
    }

    #[test]
    fn confirmed_replay_reconstructs_raw_provider_result_and_rejects_tampering() {
        let input = input();
        let dispatch = "a".repeat(64);
        let mut evidence = posted();
        let VerifiedEvidence::Posted(post) = verify_evidence(&input, &dispatch, posted()).unwrap()
        else {
            panic!("expected posted task")
        };
        let raw = br#"{"status_code":20000,"tasks":[{"status_code":20000,"id":"fixture-paid-task","cost":0,"result":[{"items":[{"type":"organic","rank_group":1,"title":"Source","url":"https://example.org/","description":"Discovery"}]}]}]}"#;
        let TaskRead::Completed(complete) = parse_get_response(raw, &post.task_id, &input).unwrap()
        else {
            panic!("expected completed provider response")
        };
        let (result, cost) = result_from_provider(&input, &dispatch, &post, &complete).unwrap();
        evidence.result_raw = Some(raw.to_vec());
        evidence.output_bytes = Some(result.receipt_bytes.clone());
        evidence.receipt_bytes = Some(serde_json::to_vec(&result).unwrap());
        evidence.actual_cost = Some(cost);
        let VerifiedEvidence::Confirmed(replayed) = verify_evidence(
            &input,
            &dispatch,
            StoredEvidence {
                task_id: evidence.task_id.clone(),
                post_raw: evidence.post_raw.clone(),
                post_cost: evidence.post_cost,
                result_raw: evidence.result_raw.clone(),
                output_bytes: evidence.output_bytes.clone(),
                receipt_bytes: evidence.receipt_bytes.clone(),
                actual_cost: evidence.actual_cost,
            },
        )
        .unwrap() else {
            panic!("expected confirmed")
        };
        assert_eq!(
            serde_json::to_vec(&replayed).unwrap(),
            serde_json::to_vec(&result).unwrap()
        );
        evidence.actual_cost = Some(cost - 1);
        assert!(matches!(
            verify_evidence(&input, &dispatch, evidence),
            Err(PaidFailure::EvidenceInvalid)
        ));
        let mut partial = posted();
        partial.actual_cost = Some(600);
        assert!(matches!(
            verify_evidence(&input, &dispatch, partial),
            Err(PaidFailure::EvidenceInvalid)
        ));
    }
}
