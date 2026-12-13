//! Read-only paid result verification in the authenticated native command
//! client. This feature is never enabled in the generic Temporal worker.
use anyhow::{ensure, Context, Result};
use dataforseo_contracts::{
    demand::{DemandPageRequestV1, DemandResultPageV1, MAX_DEMAND_READ_PAGE_ROWS},
    demand_wire::{DemandStoredEvidence, DemandTaskRequest},
    research::{CompetitorDomainsPageV1, CompetitorDomainsResultV1, DiscoverCompetitorDomainsV1},
    research_wire::ResearchTaskRequest,
};
use operation_protocol::{Operation, OperationInstanceId};
use serde::{Deserialize, Serialize};
use temporal_owner_history::ObservedCompletedOwnerV1;
use uuid::Uuid;

use super::NativePolicy;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchivePageSelection {
    pub(crate) step: OperationInstanceId,
    offset: u32,
    limit: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArchiveReadRequest {
    pub(crate) archive_page: ArchivePageSelection,
}

impl ArchiveReadRequest {
    pub(crate) fn valid(&self) -> bool {
        let selection = &self.archive_page;
        let step = selection.step.as_str();
        (1..=64).contains(&step.len())
            && step
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            && (1..=MAX_DEMAND_READ_PAGE_ROWS).contains(&selection.limit)
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "page", rename_all = "snake_case")]
enum ArchivePage {
    Demand(DemandResultPageV1),
    Competitors(CompetitorDomainsPageV1),
}

#[derive(Serialize)]
pub(crate) struct VerifiedArchivePage {
    status: &'static str,
    request_id: String,
    parent_workflow_run_id: String,
    step: OperationInstanceId,
    archive_page: ArchivePage,
}

enum ArchivedRequest {
    Demand(DemandTaskRequest),
    Competitors(ResearchTaskRequest),
}

impl NativePolicy {
    pub(crate) async fn read_paid_archive(
        &self,
        request: ArchiveReadRequest,
        proof: &ObservedCompletedOwnerV1,
        child_run_id: &str,
    ) -> Result<VerifiedArchivePage> {
        ensure!(request.valid(), "invalid archive page selection");
        let invocation = proof.invocation();
        let checked = &invocation.checked_dispatch;
        let result = proof.result();
        let selection = request.archive_page;
        ensure!(
            checked.instance == selection.step,
            "archive step differs from History"
        );
        let page = DemandPageRequestV1 {
            offset: selection.offset,
            limit: selection.limit,
        };
        let (archive, archived_request) = if checked.operation
            == DiscoverCompetitorDomainsV1::contract().reference
        {
            ensure!(
                page.limit <= dataforseo_contracts::research::MAX_COMPETITOR_READ_PAGE_ROWS,
                "competitor page exceeds bounded read limit"
            );
            let request = ResearchTaskRequest::from_invocation(invocation)?;
            let compact: CompetitorDomainsResultV1 = serde_json::from_slice(&result.receipt_bytes)?;
            (compact.archive, ArchivedRequest::Competitors(request))
        } else {
            let request = DemandTaskRequest::from_invocation(invocation)?;
            let archive = request.archive_from_owner_result(&checked.execution_key, result)?;
            (archive, ArchivedRequest::Demand(request))
        };
        ensure!(
            !archive.admission_id.is_nil()
                && archive.dispatch_execution_key == checked.execution_key,
            "archive identity differs from History"
        );
        // SQL checks the same immutable ledger row against the authenticated
        // Start, original Child bytes and identity. The caller never selects
        // an admission, raw command, principal or database credential.
        type Evidence = (
            String,
            Vec<u8>,
            i64,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            Option<i64>,
        );
        let (task, post, post_cost, raw, output, receipt, actual_cost): Evidence = sqlx::query_as(
            "SELECT * FROM pipeline.read_dataforseo_installed_archive_v1(
                $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(Uuid::parse_str(&checked.scope.run_id)?)
        .bind(&self.context)
        .bind(&self.principal)
        .bind(proof.parent_start_bytes())
        .bind(&invocation.parent.run_id)
        .bind(child_run_id)
        .bind(serde_json::to_vec(invocation)?)
        .bind(checked.instance.as_str())
        .bind(archive.admission_id)
        .bind(&invocation.command_bytes)
        .bind(&checked.execution_key)
        .fetch_one(&self.pool)
        .await
        .context("installed archive evidence unavailable")?;
        ensure!(
            receipt.as_deref() == Some(serde_json::to_vec(result)?.as_slice()),
            "archive SQL receipt differs from exact Child result"
        );
        let stored = DemandStoredEvidence {
            task_id: &task,
            post_raw: &post,
            post_cost,
            result_raw: raw.as_deref(),
            output_bytes: output.as_deref(),
            receipt_bytes: receipt.as_deref(),
            actual_cost,
        };
        let archive_page = match archived_request {
            ArchivedRequest::Demand(request) => {
                ArchivePage::Demand(request.verify_stored_page(&archive, page, stored)?)
            }
            ArchivedRequest::Competitors(request) => {
                ArchivePage::Competitors(request.verify_competitor_page(result, page, stored)?)
            }
        };
        let response = VerifiedArchivePage {
            status: "verified_paid_archive_page",
            request_id: checked.scope.run_id.clone(),
            parent_workflow_run_id: invocation.parent.run_id.clone(),
            step: checked.instance.clone(),
            archive_page,
        };
        operation_protocol::enforce_json_budget(
            &response,
            operation_protocol::signed_native_mcp_v1::NATIVE_MCP_MAX_REPLY_BYTES - 4096,
            "paid_archive_page",
        )?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_selection_is_bounded_and_has_no_raw_authority() {
        let valid = br#"{"archive_page":{"step":"one_step","offset":0,"limit":100}}"#;
        assert!(serde_json::from_slice::<ArchiveReadRequest>(valid)
            .unwrap()
            .valid());
        for invalid in [
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":0}}"#.as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":251}}"#.as_slice(),
            br#"{"archive_page":{"step":"a/b","offset":0,"limit":1}}"#.as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":1,"admission_id":"forged"}}"#
                .as_slice(),
            br#"{"archive_page":{"step":"one_step","offset":0,"limit":1},"target":"schedule"}"#
                .as_slice(),
        ] {
            assert!(!serde_json::from_slice::<ArchiveReadRequest>(invalid).is_ok_and(|r| r.valid()));
        }
    }
}
