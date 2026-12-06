//! Typed wire codec for the existing DataForSEO paid owner. Pure: neither
//! constructing a request nor decoding evidence supplies an effect permit.
use crate::demand::*;
use crate::{
    decode_owner_invocation, decode_owner_validation, money::usd_micros, AdmittedArtifactV1,
    DataForSeoContractError, Operation, OwnerInvocationV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PortId, RunScope, SCHEMA_REVISION,
};
use operation_protocol::OwnerResultV1;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Public Standard price checked 2026-12-06. Installed tariff must be
/// independently verified and may be higher; GET is not billed.
pub const STANDARD_TASK_MIN_USD_MICROS: u64 = 60_000;
pub const LIVE_TASK_MIN_USD_MICROS: u64 = 90_000;
// Raw transport resource guard, not a Temporal payload budget. Results must
// be durably stored and read by reference before a live route is admitted.
pub const MAX_DEMAND_RAW_BYTES: usize = 128 * 1024 * 1024;
const MAX_POST_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderStage {
    StandardPost,
    StandardGet,
    Live,
}

impl ProviderStage {
    fn path(self) -> &'static str {
        match self {
            Self::StandardPost => "task_post",
            Self::StandardGet => "task_get",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone)]
enum Request {
    Ideas(KeywordIdeasRequestV1),
    Metrics(KeywordMetricsRequestV1),
}

impl Request {
    fn target(&self) -> &DemandTargetV1 {
        match self {
            Self::Ideas(input) => &input.target,
            Self::Metrics(input) => &input.target,
        }
    }

    fn terms(&self) -> &[String] {
        match self {
            Self::Ideas(input) => &input.seed_keywords,
            Self::Metrics(input) => &input.keywords,
        }
    }

    fn function(&self) -> &'static str {
        match self {
            Self::Ideas(_) => "keywords_for_keywords",
            Self::Metrics(_) => "search_volume",
        }
    }

    fn input_hash(&self) -> Result<String, DemandFailureV1> {
        let bytes = match self {
            Self::Ideas(input) => serde_json::to_vec(input),
            Self::Metrics(input) => serde_json::to_vec(input),
        }
        .map_err(|_| DemandFailureV1::Evidence)?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }
}

fn first_day(month: DemandMonthV1) -> String {
    format!("{:04}-{:02}-01", month.year, month.month)
}

fn last_day(month: DemandMonthV1) -> String {
    let leap = month.year % 4 == 0 && (month.year % 100 != 0 || month.year % 400 == 0);
    let day = match month.month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    format!("{:04}-{:02}-{day:02}", month.year, month.month)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Query {
    keywords: Vec<String>,
    location_code: i64,
    language_code: String,
    #[serde(default)]
    search_partners: bool,
    date_from: String,
    date_to: String,
    tag: String,
}

#[derive(Debug, Deserialize)]
struct Echo {
    api: String,
    function: String,
    se: String,
    #[serde(flatten)]
    query: Query,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Decimal {
    Number(serde_json::Number),
    Text(String),
}

impl Decimal {
    fn micros(&self) -> Result<u64, DemandFailureV1> {
        let raw = match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text.clone(),
        };
        usd_micros(&raw).ok_or(DemandFailureV1::Evidence)
    }
}

#[derive(Debug, Deserialize)]
struct ProviderEnvelope {
    status_code: u32,
    tasks: Vec<ProviderTask>,
}

#[derive(Debug, Deserialize)]
struct ProviderTask {
    id: Uuid,
    status_code: u32,
    cost: Decimal,
    result_count: u32,
    path: Vec<String>,
    data: Echo,
    result: Option<Vec<ProviderRow>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
enum Competition {
    Low,
    Medium,
    High,
}

#[derive(Debug, Deserialize)]
struct ProviderMonth {
    year: u16,
    month: u8,
    search_volume: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ProviderRow {
    keyword: String,
    spell: Option<String>,
    location_code: Option<i64>,
    language_code: Option<String>,
    search_partners: bool,
    competition: Option<Competition>,
    competition_index: Option<u8>,
    search_volume: Option<u64>,
    cpc: Option<Decimal>,
    monthly_searches: Option<Vec<ProviderMonth>>,
}

impl ProviderRow {
    fn normalize(self, target: &DemandTargetV1) -> Result<KeywordDemandRowV1, DemandFailureV1> {
        if self
            .location_code
            .is_some_and(|code| code != target.location_code)
            || self
                .language_code
                .as_ref()
                .is_some_and(|code| code != &target.language_code)
            || self.search_partners != target.search_partners
        {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(KeywordDemandRowV1 {
            keyword: self.keyword,
            corrected_keyword: self.spell,
            estimated_monthly_searches: self.search_volume,
            paid_competition: self.competition.map(|value| match value {
                Competition::Low => PaidCompetitionV1::Low,
                Competition::Medium => PaidCompetitionV1::Medium,
                Competition::High => PaidCompetitionV1::High,
            }),
            paid_competition_index: self.competition_index,
            cpc_usd_micros: self.cpc.map(|value| value.micros()).transpose()?,
            monthly_searches: self.monthly_searches.map(|months| {
                months
                    .into_iter()
                    .map(|month| MonthlyDemandV1 {
                        period: DemandMonthV1 {
                            year: month.year,
                            month: month.month,
                        },
                        estimated_searches: month.search_volume,
                    })
                    .collect()
            }),
        })
    }
}

/// Immutable binding of a typed request to one fixed provider function.
/// Reconstruct from the approved original input when reading saved evidence;
/// do not re-quote an already posted/confirmed task.
#[derive(Debug, Clone)]
pub struct DemandTaskRequest {
    request: Request,
    wire: Query,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandPostReceipt {
    task_id: Uuid,
    cost_usd_micros: u64,
    input_hash: String,
}

impl DemandPostReceipt {
    pub fn task_id(&self) -> Uuid {
        self.task_id
    }

    pub fn cost_usd_micros(&self) -> u64 {
        self.cost_usd_micros
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DemandOutput {
    Ideas(KeywordIdeasEvidenceV1),
    Metrics(KeywordMetricsEvidenceV1),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DemandRead {
    Pending,
    Completed(Box<DemandOutput>),
}

/// Borrowed immutable ledger evidence. This pure verifier owns the exact
/// typed reconstruction used by both the paid worker and the read operator;
/// it has no database, network, or authorization capability.
pub struct DemandStoredEvidence<'a> {
    pub task_id: &'a str,
    pub post_raw: &'a [u8],
    pub post_cost: i64,
    pub result_raw: Option<&'a [u8]>,
    pub output_bytes: Option<&'a [u8]>,
    pub receipt_bytes: Option<&'a [u8]>,
    pub actual_cost: Option<i64>,
}

fn invocation_error(error: DataForSeoContractError) -> DemandFailureV1 {
    match error {
        DataForSeoContractError::Encoding => DemandFailureV1::Encoding,
        _ => DemandFailureV1::InvalidOwnerInvocation,
    }
}

fn validation_error(error: DataForSeoContractError) -> DemandFailureV1 {
    match error {
        DataForSeoContractError::Encoding => DemandFailureV1::Encoding,
        _ => DemandFailureV1::InvalidOwnerValidation,
    }
}

/// Native validation of the two exact demand contracts. No network effect or
/// paid admission is inferred from this result.
pub fn validate_demand_owner_request(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, DemandFailureV1> {
    if request.operation == DiscoverKeywordIdeasV1::contract().reference {
        let input = decode_owner_validation::<DiscoverKeywordIdeasV1>(request, "input")
            .map_err(validation_error)?;
        input.validate(&request.scope)?;
    } else if request.operation == QueryKeywordMetricsV1::contract().reference {
        let input = decode_owner_validation::<QueryKeywordMetricsV1>(request, "input")
            .map_err(validation_error)?;
        input.validate(&request.scope)?;
    } else {
        return Err(DemandFailureV1::InvalidOwnerValidation);
    }
    OwnerValidationResultV1::accepted(request).map_err(|_| DemandFailureV1::InvalidOwnerValidation)
}

impl DemandOutput {
    pub fn page(
        &self,
        archive: &DemandArchiveRefV1,
        request: DemandPageRequestV1,
        raw: &[u8],
    ) -> Result<DemandResultPageV1, DemandFailureV1> {
        if !(1..=MAX_DEMAND_READ_PAGE_ROWS).contains(&request.limit) {
            return Err(DemandFailureV1::Page);
        }
        let reconstructed =
            self.archive_reference(archive.admission_id, &archive.dispatch_execution_key, raw)?;
        if &reconstructed != archive {
            return Err(DemandFailureV1::Evidence);
        }
        let (evidence, rows) = match self {
            Self::Ideas(output) => (&output.evidence, &output.suggestions),
            Self::Metrics(output) => (&output.evidence, &output.observations),
        };
        let total = evidence.provider_result_count;
        if request.offset > total {
            return Err(DemandFailureV1::Page);
        }
        let end = request.offset.saturating_add(request.limit).min(total);
        let page = DemandRowsPageV1 {
            archive: archive.clone(),
            evidence: evidence.clone(),
            offset: request.offset,
            next_offset: (end < total).then_some(end),
            rows: rows[request.offset as usize..end as usize].to_vec(),
        };
        Ok(match self {
            Self::Ideas(output) => DemandResultPageV1::Ideas {
                page,
                seed_keywords: output.seed_keywords.clone(),
            },
            Self::Metrics(output) => DemandResultPageV1::Metrics {
                page,
                keywords: output.keywords.clone(),
                unreturned_keywords: output.unreturned_keywords.clone(),
            },
        })
    }

    /// Derive the exact locator from fully checked provider evidence.
    pub fn archive_reference(
        &self,
        admission_id: Uuid,
        dispatch_key: &str,
        raw: &[u8],
    ) -> Result<DemandArchiveRefV1, DemandFailureV1> {
        let (evidence, normalized) = match self {
            Self::Ideas(output) => (&output.evidence, serde_json::to_vec(output)),
            Self::Metrics(output) => (&output.evidence, serde_json::to_vec(output)),
        };
        let normalized = normalized.map_err(|_| DemandFailureV1::Encoding)?;
        if admission_id.is_nil()
            || dispatch_key.len() != 64
            || !dispatch_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || raw.is_empty()
            || raw.len() > MAX_DEMAND_RAW_BYTES
            || match self {
                Self::Ideas(output) => output.suggestions.len(),
                Self::Metrics(output) => output.observations.len(),
            } != evidence.provider_result_count as usize
            || evidence.provider_response_hash != blake3::hash(raw).to_hex().to_string()
        {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(DemandArchiveRefV1 {
            admission_id,
            dispatch_execution_key: dispatch_key.to_owned(),
            raw_bytes: raw.len() as u64,
            normalized_bytes: normalized.len() as u64,
            normalized_hash: blake3::hash(&normalized).to_hex().to_string(),
        })
    }

    /// Build the compact result only from fully checked provider evidence.
    /// Full normalized rows are reproducible from the immutable raw receipt;
    /// they never need to be copied into a Temporal payload.
    pub fn archive_payload(
        &self,
        admission_id: Uuid,
        dispatch_key: &str,
        raw: &[u8],
    ) -> Result<(Vec<u8>, u64), DemandFailureV1> {
        let archive = self.archive_reference(admission_id, dispatch_key, raw)?;
        let evidence = match self {
            Self::Ideas(output) => &output.evidence,
            Self::Metrics(output) => &output.evidence,
        };
        let payload = match self {
            Self::Ideas(_) => serde_json::to_vec(&KeywordIdeasResultV1 {
                evidence: evidence.clone(),
                archive,
            }),
            Self::Metrics(_) => serde_json::to_vec(&KeywordMetricsResultV1 {
                evidence: evidence.clone(),
                archive,
            }),
        }
        .map_err(|_| DemandFailureV1::Encoding)?;
        Ok((payload, evidence.provider_reported_cost_usd_micros))
    }
}

impl DemandTaskRequest {
    /// The one canonical compact owner-result envelope. The payload must
    /// originate from checked Demand evidence, not from caller assertions.
    pub fn owner_result(&self, dispatch: &str, payload: Vec<u8>) -> OwnerResultV1 {
        let port = PortId::from("output");
        OwnerResultV1 {
            dispatch_execution_key: dispatch.to_owned(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: self.contract().outputs[&port].clone(),
                    scope: self.scope().clone(),
                    provenance: format!("dataforseo:paid-demand:{dispatch}"),
                    payload: payload.clone(),
                },
            )]),
            receipt_bytes: payload,
        }
    }

    /// Recover only a candidate archive from an already attested Child
    /// result. The subsequent ledger verification must reconstruct it from
    /// the provider bytes before any row is returned.
    pub fn archive_from_owner_result(
        &self,
        dispatch: &str,
        result: &OwnerResultV1,
    ) -> Result<DemandArchiveRefV1, DemandFailureV1> {
        let archive = match &self.request {
            Request::Ideas(_) => {
                serde_json::from_slice::<KeywordIdeasResultV1>(&result.receipt_bytes)
                    .map_err(|_| DemandFailureV1::Encoding)?
                    .archive
            }
            Request::Metrics(_) => {
                serde_json::from_slice::<KeywordMetricsResultV1>(&result.receipt_bytes)
                    .map_err(|_| DemandFailureV1::Encoding)?
                    .archive
            }
        };
        let expected = self.owner_result(dispatch, result.receipt_bytes.clone());
        if archive.admission_id.is_nil()
            || archive.dispatch_execution_key != dispatch
            || serde_json::to_vec(&expected).map_err(|_| DemandFailureV1::Encoding)?
                != serde_json::to_vec(result).map_err(|_| DemandFailureV1::Encoding)?
        {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(archive)
    }

    /// Verify the immutable POST and confirmed result against the same
    /// command and exact receipt, then expose a bounded normalized page.
    pub fn verify_stored_page(
        &self,
        archive: &DemandArchiveRefV1,
        page: DemandPageRequestV1,
        stored: DemandStoredEvidence<'_>,
    ) -> Result<DemandResultPageV1, DemandFailureV1> {
        use crate::DataForSeoPaidFailureV1;

        if !(1..=MAX_DEMAND_READ_PAGE_ROWS).contains(&page.limit) {
            return Err(DemandFailureV1::Page);
        }
        let post = self.parse_post(stored.post_raw)?;
        if post.task_id().to_string() != stored.task_id
            || i64::try_from(post.cost_usd_micros()).ok() != Some(stored.post_cost)
        {
            return Err(DemandFailureV1::Evidence);
        }
        let (raw, output_bytes, receipt_bytes, cost) = match (
            stored.result_raw,
            stored.output_bytes,
            stored.receipt_bytes,
            stored.actual_cost,
        ) {
            (Some(raw), Some(output), Some(receipt), Some(cost)) => (raw, output, receipt, cost),
            (None, None, None, None) => return Err(DataForSeoPaidFailureV1::Pending.into()),
            _ => return Err(DemandFailureV1::Evidence),
        };
        let DemandRead::Completed(output) = self.parse_completion(&post, stored.post_raw, raw)?
        else {
            return Err(DemandFailureV1::Evidence);
        };
        let (expected, actual_cost) =
            output.archive_payload(archive.admission_id, &archive.dispatch_execution_key, raw)?;
        let result = self.owner_result(&archive.dispatch_execution_key, expected.clone());
        if expected != output_bytes
            || i64::try_from(actual_cost).ok() != Some(cost)
            || serde_json::to_vec(&result).map_err(|_| DemandFailureV1::Encoding)? != receipt_bytes
        {
            return Err(DemandFailureV1::Evidence);
        }
        output.page(archive, page, raw)
    }

    pub fn mode(&self) -> DemandModeV1 {
        self.request.target().mode
    }

    pub fn post_response_limit(&self) -> usize {
        match self.mode() {
            DemandModeV1::Standard => MAX_POST_BYTES,
            DemandModeV1::Live => MAX_DEMAND_RAW_BYTES,
        }
    }

    pub fn max_cost_usd_micros(&self) -> u64 {
        self.request.target().max_cost_usd_micros
    }

    pub fn scope(&self) -> &RunScope {
        &self.request.target().scope
    }

    pub fn contract(&self) -> crate::OperationContract {
        match &self.request {
            Request::Ideas(_) => DiscoverKeywordIdeasV1::contract(),
            Request::Metrics(_) => QueryKeywordMetricsV1::contract(),
        }
    }

    /// Decode from checked, externally bound command bytes. The Activity
    /// still must establish SQL/History admission before it may send a POST.
    pub fn from_invocation(invocation: &OwnerInvocationV1) -> Result<Self, DemandFailureV1> {
        let dispatch = &invocation.checked_dispatch;
        if dispatch.operation == DiscoverKeywordIdeasV1::contract().reference {
            let input = decode_owner_invocation::<DiscoverKeywordIdeasV1>(invocation, "input")
                .map_err(invocation_error)?;
            Self::ideas(input, &dispatch.scope)
        } else if dispatch.operation == QueryKeywordMetricsV1::contract().reference {
            let input = decode_owner_invocation::<QueryKeywordMetricsV1>(invocation, "input")
                .map_err(invocation_error)?;
            Self::metrics(input, &dispatch.scope)
        } else {
            Err(DemandFailureV1::InvalidOwnerInvocation)
        }
    }

    pub fn ideas(input: KeywordIdeasRequestV1, scope: &RunScope) -> Result<Self, DemandFailureV1> {
        input.validate(scope)?;
        Self::new(Request::Ideas(input))
    }

    pub fn metrics(
        input: KeywordMetricsRequestV1,
        scope: &RunScope,
    ) -> Result<Self, DemandFailureV1> {
        input.validate(scope)?;
        Self::new(Request::Metrics(input))
    }

    fn new(request: Request) -> Result<Self, DemandFailureV1> {
        let target = request.target();
        let wire = Query {
            keywords: request
                .terms()
                .iter()
                .map(|term| term.to_lowercase())
                .collect(),
            location_code: target.location_code,
            language_code: target.language_code.clone(),
            search_partners: target.search_partners,
            date_from: first_day(target.period.from),
            date_to: last_day(target.period.through),
            tag: request.input_hash()?,
        };
        Ok(Self { request, wire })
    }

    /// Check only a NEW send, using the provider's actual available period
    /// and operator-owned tariff. Not a substitute for SQL/History admission.
    pub fn authorize_quote(
        &self,
        available: &DemandPeriodV1,
        tariff_usd_micros: u64,
    ) -> Result<(), DemandFailureV1> {
        let target = self.request.target();
        if target.period.from < available.from || target.period.through > available.through {
            return Err(DemandFailureV1::Period);
        }
        let minimum = match target.mode {
            DemandModeV1::Standard => STANDARD_TASK_MIN_USD_MICROS,
            DemandModeV1::Live => LIVE_TASK_MIN_USD_MICROS,
        };
        if tariff_usd_micros < minimum || tariff_usd_micros > target.max_cost_usd_micros
        {
            return Err(DemandFailureV1::Budget);
        }
        Ok(())
    }

    pub fn post_path(&self) -> &'static str {
        match (&self.request, self.mode()) {
            (Request::Ideas(_), DemandModeV1::Standard) => {
                "v3/keywords_data/google_ads/keywords_for_keywords/task_post"
            }
            (Request::Metrics(_), DemandModeV1::Standard) => {
                "v3/keywords_data/google_ads/search_volume/task_post"
            }
            (Request::Ideas(_), DemandModeV1::Live) => {
                "v3/keywords_data/google_ads/keywords_for_keywords/live"
            }
            (Request::Metrics(_), DemandModeV1::Live) => {
                "v3/keywords_data/google_ads/search_volume/live"
            }
        }
    }

    pub fn get_path(&self, receipt: &DemandPostReceipt) -> Result<String, DemandFailureV1> {
        self.verify_receipt(receipt)?;
        if self.mode() != DemandModeV1::Standard {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(format!(
            "v3/keywords_data/google_ads/{}/task_get/{}",
            self.request.function(),
            receipt.task_id
        ))
    }

    pub fn post_body(&self) -> Result<Vec<u8>, DemandFailureV1> {
        serde_json::to_vec(&[&self.wire]).map_err(|_| DemandFailureV1::Evidence)
    }

    fn task(&self, raw: &[u8], stage: ProviderStage) -> Result<ProviderTask, DemandFailureV1> {
        let cap = if stage == ProviderStage::StandardPost {
            MAX_POST_BYTES
        } else {
            MAX_DEMAND_RAW_BYTES
        };
        if raw.len() > cap {
            return Err(DemandFailureV1::Evidence);
        }
        let mut envelope: ProviderEnvelope =
            serde_json::from_slice(raw).map_err(|_| DemandFailureV1::Evidence)?;
        if envelope.status_code != 20000 || envelope.tasks.len() != 1 {
            return Err(DemandFailureV1::Evidence);
        }
        let task = envelope.tasks.pop().ok_or(DemandFailureV1::Evidence)?;
        let mut path = vec![
            "v3".to_owned(),
            "keywords_data".to_owned(),
            "google_ads".to_owned(),
            self.request.function().to_owned(),
            stage.path().to_owned(),
        ];
        if stage == ProviderStage::StandardGet {
            path.push(task.id.to_string());
        }
        if task.id.is_nil()
            || task.path != path
            || task.data.api != "keywords_data"
            || task.data.se != "google_ads"
            || task.data.function != self.request.function()
            || task.data.query != self.wire
        {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(task)
    }

    pub fn parse_post(&self, raw: &[u8]) -> Result<DemandPostReceipt, DemandFailureV1> {
        let stage = match self.mode() {
            DemandModeV1::Standard => ProviderStage::StandardPost,
            DemandModeV1::Live => ProviderStage::Live,
        };
        let task = self.task(raw, stage)?;
        let cost = task.cost.micros()?;
        let valid = match stage {
            ProviderStage::StandardPost => {
                task.status_code == 20100 && task.result_count == 0 && task.result.is_none()
            }
            ProviderStage::Live => task.status_code == 20000,
            ProviderStage::StandardGet => false,
        };
        if !valid || cost > self.request.target().max_cost_usd_micros {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(DemandPostReceipt {
            task_id: task.id,
            cost_usd_micros: cost,
            input_hash: self.wire.tag.clone(),
        })
    }

    fn verify_receipt(&self, receipt: &DemandPostReceipt) -> Result<(), DemandFailureV1> {
        if receipt.input_hash != self.wire.tag
            || receipt.task_id.is_nil()
            || receipt.cost_usd_micros > self.request.target().max_cost_usd_micros
        {
            return Err(DemandFailureV1::Evidence);
        }
        Ok(())
    }

    pub fn parse_get(
        &self,
        receipt: &DemandPostReceipt,
        raw: &[u8],
    ) -> Result<DemandRead, DemandFailureV1> {
        self.verify_receipt(receipt)?;
        if self.mode() != DemandModeV1::Standard {
            return Err(DemandFailureV1::Evidence);
        }
        let task = self.task(raw, ProviderStage::StandardGet)?;
        if task.id != receipt.task_id || task.cost.micros()? != 0 {
            return Err(DemandFailureV1::Evidence);
        }
        if matches!(task.status_code, 40601 | 40602) {
            return if task.result_count == 0 && task.result.is_none() {
                Ok(DemandRead::Pending)
            } else {
                Err(DemandFailureV1::Evidence)
            };
        }
        self.normalize_completed(task, receipt, raw)
    }

    /// The Live POST is itself the result. A recorded response can be
    /// normalized after a restart without another provider request.
    /// Standard still requires its independently recorded GET result.
    pub fn parse_completion(
        &self,
        receipt: &DemandPostReceipt,
        post_raw: &[u8],
        raw: &[u8],
    ) -> Result<DemandRead, DemandFailureV1> {
        match self.mode() {
            DemandModeV1::Standard => self.parse_get(receipt, raw),
            DemandModeV1::Live => {
                self.verify_receipt(receipt)?;
                if raw != post_raw {
                    return Err(DemandFailureV1::Evidence);
                }
                let task = self.task(raw, ProviderStage::Live)?;
                if task.id != receipt.task_id || task.cost.micros()? != receipt.cost_usd_micros {
                    return Err(DemandFailureV1::Evidence);
                }
                self.normalize_completed(task, receipt, raw)
            }
        }
    }

    fn normalize_completed(
        &self,
        task: ProviderTask,
        receipt: &DemandPostReceipt,
        raw: &[u8],
    ) -> Result<DemandRead, DemandFailureV1> {
        if task.status_code != 20000 {
            return Err(DemandFailureV1::Evidence);
        }
        let raw_rows = task.result.unwrap_or_default();
        if usize::try_from(task.result_count).ok() != Some(raw_rows.len()) {
            return Err(DemandFailureV1::Evidence);
        }
        let target = self.request.target();
        let max_rows = match &self.request {
            Request::Ideas(_) => MAX_IDEA_RESULTS,
            Request::Metrics(_) => MAX_METRIC_KEYWORDS,
        };
        if raw_rows.len() > max_rows {
            return Err(DemandFailureV1::Evidence);
        }
        let rows = raw_rows
            .into_iter()
            .map(|row| row.normalize(target))
            .collect::<Result<Vec<_>, _>>()?;
        let evidence = DemandEvidenceV1 {
            schema_revision: SCHEMA_REVISION,
            target: target.clone(),
            provider_task_id: task.id,
            input_hash: self.wire.tag.clone(),
            provider_response_hash: blake3::hash(raw).to_hex().to_string(),
            provider_reported_cost_usd_micros: receipt.cost_usd_micros,
            provider_result_count: task.result_count,
        };
        let output = match &self.request {
            Request::Ideas(input) => {
                let output = KeywordIdeasEvidenceV1 {
                    evidence,
                    seed_keywords: input.seed_keywords.clone(),
                    suggestions: rows,
                };
                output.validate(input)?;
                DemandOutput::Ideas(output)
            }
            Request::Metrics(input) => {
                let observed: std::collections::BTreeSet<_> =
                    rows.iter().map(|row| row.keyword.to_lowercase()).collect();
                let unreturned_keywords = input
                    .keywords
                    .iter()
                    .filter(|term| !observed.contains(&term.to_lowercase()))
                    .cloned()
                    .collect();
                let output = KeywordMetricsEvidenceV1 {
                    evidence,
                    keywords: input.keywords.clone(),
                    observations: rows,
                    unreturned_keywords,
                };
                output.validate(input)?;
                DemandOutput::Metrics(output)
            }
        };
        Ok(DemandRead::Completed(Box::new(output)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TASK: &str = "123e4567-e89b-42d3-a456-426614174001";

    fn target() -> DemandTargetV1 {
        DemandTargetV1 {
            scope: RunScope {
                tenant_id: "fixture".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            location_code: 2840,
            language_code: "en".into(),
            search_partners: false,
            period: DemandPeriodV1 {
                from: DemandMonthV1 {
                    year: 2024,
                    month: 1,
                },
                through: DemandMonthV1 {
                    year: 2024,
                    month: 2,
                },
            },
            max_cost_usd_micros: 100_000,
            mode: DemandModeV1::Standard,
        }
    }

    fn metrics() -> DemandTaskRequest {
        let target = target();
        let scope = target.scope.clone();
        DemandTaskRequest::metrics(
            KeywordMetricsRequestV1 {
                schema_revision: 1,
                target,
                keywords: vec!["Kitchen".into(), "unreturned".into()],
            },
            &scope,
        )
        .unwrap()
    }

    fn response(
        request: &DemandTaskRequest,
        post: bool,
        status: u32,
        result: serde_json::Value,
    ) -> serde_json::Value {
        let mut data = serde_json::to_value(&request.wire).unwrap();
        data["api"] = json!("keywords_data");
        data["se"] = json!("google_ads");
        data["function"] = json!(request.request.function());
        let mut path = vec![
            "v3",
            "keywords_data",
            "google_ads",
            request.request.function(),
            if post { "task_post" } else { "task_get" },
        ];
        if !post {
            path.push(TASK);
        }
        json!({
            "status_code": 20000,
            "tasks": [{
                "id": TASK,
                "status_code": status,
                "cost": if post { 0.06 } else { 0.0 },
                "path": path,
                "data": data,
                "result_count": result.as_array().map_or(0, Vec::len),
                "result": result,
            }]
        })
    }

    fn bytes(value: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    #[test]
    fn live_exact_method_charge_and_result_never_use_standard_get() {
        for ideas in [true, false] {
            let mut live_target = target();
            live_target.mode = DemandModeV1::Live;
            let scope = live_target.scope.clone();
            let task = if ideas {
                DemandTaskRequest::ideas(
                    KeywordIdeasRequestV1 {
                        schema_revision: 1,
                        target: live_target,
                        seed_keywords: vec!["kitchen".into()],
                    },
                    &scope,
                )
                .unwrap()
            } else {
                DemandTaskRequest::metrics(
                    KeywordMetricsRequestV1 {
                        schema_revision: 1,
                        target: live_target,
                        keywords: vec!["kitchen".into()],
                    },
                    &scope,
                )
                .unwrap()
            };
            assert!(task.post_path().ends_with("/live"));
            assert!(task.authorize_quote(&target().period, 89_999).is_err());
            assert!(task.authorize_quote(&target().period, 90_000).is_ok());
            let mut value = response(
                &task,
                true,
                20000,
                json!([{"keyword":"kitchen","search_partners":false,"search_volume":0}]),
            );
            value["tasks"][0]["path"][4] = json!("live");
            value["tasks"][0]["cost"] = json!(0.09);
            let raw = bytes(&value);
            let receipt = task.parse_post(&raw).unwrap();
            assert_eq!(receipt.cost_usd_micros(), 90_000);
            assert!(task.get_path(&receipt).is_err());
            assert!(task.parse_get(&receipt, &raw).is_err());
            assert!(matches!(
                task.parse_completion(&receipt, &raw, &raw).unwrap(),
                DemandRead::Completed(_)
            ));
            assert!(task.parse_completion(&receipt, &raw, b"forged").is_err());
            value["tasks"][0]["path"][4] = json!("task_post");
            assert!(task.parse_post(&bytes(&value)).is_err());
        }
    }

    #[test]
    fn exact_wire_and_quote_use_actual_provider_period() {
        let task = metrics();
        let wire = task.post_body().unwrap();
        let text = std::str::from_utf8(&wire).unwrap();
        assert!(text.contains("2024-02-29"));
        assert!(text.contains("kitchen"));
        assert!(task.post_path().ends_with("search_volume/task_post"));
        assert_eq!(
            task.authorize_quote(&target().period, 59_999),
            Err(DemandFailureV1::Budget)
        );
        assert!(task.authorize_quote(&target().period, 60_000).is_ok());
        let mut available = target().period;
        available.through = available.from;
        assert_eq!(
            task.authorize_quote(&available, 60_000),
            Err(DemandFailureV1::Period)
        );
    }

    #[test]
    fn reconstructs_metrics_and_distinguishes_pending_missing_and_zero() {
        let task = metrics();
        let post = response(&task, true, 20100, json!(null));
        let receipt = task.parse_post(&bytes(&post)).unwrap();
        assert_eq!(receipt.cost_usd_micros(), 60_000);
        assert!(task.get_path(&receipt).unwrap().ends_with(TASK));
        let pending = response(&task, false, 40601, json!(null));
        assert_eq!(
            task.parse_get(&receipt, &bytes(&pending)).unwrap(),
            DemandRead::Pending
        );
        let complete = response(
            &task,
            false,
            20000,
            json!([{
                "keyword": "kitchen", "spell": null, "location_code": 2840,
                "language_code": "en", "search_partners": false,
                "competition": "LOW", "competition_index": 0, "search_volume": 0,
                "cpc": 0.0000011, "monthly_searches": [
                    {"year": 2024, "month": 2, "search_volume": null}
                ]
            }]),
        );
        let DemandRead::Completed(output) = task.parse_get(&receipt, &bytes(&complete)).unwrap()
        else {
            panic!("expected completion");
        };
        let raw = bytes(&complete);
        let admission = Uuid::parse_str(TASK).unwrap();
        let (payload, cost) = output
            .archive_payload(admission, &"a".repeat(64), &raw)
            .unwrap();
        let reference: KeywordMetricsResultV1 = serde_json::from_slice(&payload).unwrap();
        assert_eq!(cost, 60_000);
        assert_eq!(reference.archive.admission_id, admission);
        assert_eq!(reference.archive.raw_bytes, raw.len() as u64);
        assert!(output
            .archive_payload(admission, &"a".repeat(64), b"forged")
            .is_err());
        assert_eq!(
            output
                .archive_payload(admission, &"a".repeat(64), &raw)
                .unwrap()
                .0,
            payload
        );
        let page = output
            .page(
                &reference.archive,
                DemandPageRequestV1 {
                    offset: 0,
                    limit: 1,
                },
                &raw,
            )
            .unwrap();
        let DemandResultPageV1::Metrics { page, .. } = page else {
            panic!("expected metrics page");
        };
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.next_offset, None);
        let mut wrong_archive = reference.archive.clone();
        wrong_archive.normalized_hash = "b".repeat(64);
        assert!(output
            .page(
                &wrong_archive,
                DemandPageRequestV1 {
                    offset: 0,
                    limit: 1,
                },
                &raw,
            )
            .is_err());
        let DemandOutput::Metrics(output) = *output else {
            panic!("expected metrics");
        };
        assert_eq!(output.unreturned_keywords, vec!["unreturned"]);
        assert_eq!(output.observations[0].estimated_monthly_searches, Some(0));
        assert_eq!(output.observations[0].cpc_usd_micros, Some(2));
        let monthly = output.observations[0].monthly_searches.as_ref().unwrap();
        assert_eq!(monthly[0].estimated_searches, None);
        let mut forged = complete.clone();
        forged["tasks"][0]["data"]["tag"] = json!("foreign");
        assert!(task.parse_get(&receipt, &bytes(&forged)).is_err());
        let mut wrong_cost = complete.clone();
        wrong_cost["tasks"][0]["cost"] = json!(0.01);
        assert!(task.parse_get(&receipt, &bytes(&wrong_cost)).is_err());
        let mut truncated = complete;
        truncated["tasks"][0]["result_count"] = json!(2);
        assert!(task.parse_get(&receipt, &bytes(&truncated)).is_err());
    }

    #[test]
    fn ideas_use_distinct_endpoint_and_cannot_reuse_metrics_receipt() {
        let target = target();
        let scope = target.scope.clone();
        let ideas = DemandTaskRequest::ideas(
            KeywordIdeasRequestV1 {
                schema_revision: 1,
                target,
                seed_keywords: vec!["kitchen".into()],
            },
            &scope,
        )
        .unwrap();
        let metrics = metrics();
        let foreign = metrics
            .parse_post(&bytes(&response(&metrics, true, 20100, json!(null))))
            .unwrap();
        assert!(ideas.get_path(&foreign).is_err());
        assert!(ideas
            .post_path()
            .ends_with("keywords_for_keywords/task_post"));
        let receipt = ideas
            .parse_post(&bytes(&response(&ideas, true, 20100, json!(null))))
            .unwrap();
        let empty = response(&ideas, false, 20000, json!([]));
        assert!(matches!(
            ideas.parse_get(&receipt, &bytes(&empty)).unwrap(),
            DemandRead::Completed(_)
        ));
    }
}
