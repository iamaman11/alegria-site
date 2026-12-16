//! Native read-before-permit adapter for the candidate crawl @2 operation.
//! Only the existing scoped SQL capability and independently observed
//! server History can produce a continuation token. No send, route install,
//! SQL receipt write, or public network/archive mutation occurs here.

use std::path::Path;

use operation_protocol::{
    operation_dag_parent_workflow_id_v2, owner_child_workflow_id_v2, owner_content_hash, Operation,
    OwnerInvocationV1, OwnerResultV1, TemporalExecutionIdentityV4, TrustedRouteCatalog,
};
use sqlx::{Postgres, Transaction};
use temporalio_client::Client;
use uuid::Uuid;
use web_fetch_contracts::operation_owner_schema_json::{
    decode_crawl_request_v2, encode_web_owner_receipt_v1,
};
use web_fetch_contracts::site_crawl::{
    CrawlContinuationErrorV2, CrawlContinuationRefV2, SiteCrawlFailureV1, SiteCrawlFailureV2,
    SiteCrawlRequestV2, WebSiteCrawlV2, MAX_CRAWL_RESULT_BYTES_V2,
};
use web_fetch_contracts::WebOwnerLifecycleFailureV1 as Lifecycle;

use crate::crawl::{checkpoint_input_v2, verify_previous_crawl_v2, VerifiedPreviousCrawlV2};

#[derive(sqlx::FromRow)]
struct CheckpointRow {
    previous_run_id: Uuid,
    previous_parent_run: String,
    previous_child_run: String,
    previous_instance: String,
    previous_result: Vec<u8>,
    previous_sha256: String,
    previous_parent_sha256: String,
    previous_source_sha256: String,
}

fn invalid() -> CrawlContinuationErrorV2 {
    CrawlContinuationErrorV2::InvalidPreviousResult
}

fn owner_failure(failure: Lifecycle) -> SiteCrawlFailureV2 {
    SiteCrawlFailureV1::Owner(failure).into()
}

fn read_error(error: sqlx::Error) -> SiteCrawlFailureV2 {
    let code = error.as_database_error().and_then(|error| error.code());
    let failure = if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01"))
        || matches!(&error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        Lifecycle::GovernanceOrReadPending
    } else if code.as_deref() == Some("AV001") {
        Lifecycle::AdmissionDenied
    } else {
        Lifecycle::ReceiptReadFailed
    };
    owner_failure(failure)
}

impl CheckpointRow {
    fn verify_locator(
        &self,
        current_run: Uuid,
        reference: &CrawlContinuationRefV2,
    ) -> Result<(), CrawlContinuationErrorV2> {
        if self.previous_run_id.is_nil()
            || self.previous_run_id == current_run
            || self.previous_parent_run.trim().is_empty()
            || self.previous_child_run.trim().is_empty()
            || self.previous_instance.trim().is_empty()
            || !reference.is_well_formed()
            || self.previous_result.len() > MAX_CRAWL_RESULT_BYTES_V2
            || self.previous_result.is_empty()
            || owner_content_hash(&self.previous_result) != reference.result_content_hash
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn verify_observation(
        &self,
        reference: &CrawlContinuationRefV2,
        invocation: &OwnerInvocationV1,
        result: &OwnerResultV1,
        tenant_id: &str,
        digests: &(String, String, String),
    ) -> Result<(), CrawlContinuationErrorV2> {
        checkpoint_input_v2(
            reference,
            invocation,
            result,
            &self.previous_result,
            tenant_id,
        )?;
        let checked = &invocation.checked_dispatch;
        let expected_receipt = encode_web_owner_receipt_v1(
            &reference.dispatch_key,
            &checked.operation,
            &self.previous_sha256,
            &self.previous_result,
        )
        .map_err(|_| invalid())?;
        if checked.scope.run_id != self.previous_run_id.to_string()
            || checked.instance.as_str() != self.previous_instance
            || invocation.parent.workflow_id
                != operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
            || invocation.parent.run_id != self.previous_parent_run
            || digests.0 != self.previous_parent_sha256
            || digests.1 != self.previous_source_sha256
            || digests.2 != self.previous_sha256
            || result.receipt_bytes != expected_receipt
        {
            return Err(invalid());
        }
        Ok(())
    }
}

/// A prepared continuation binds the exact current Start and canonical
/// request to the verified old round. This is NOT a durable send permit.
pub struct PreparedCrawlContinuationV2 {
    request: SiteCrawlRequestV2,
    previous: VerifiedPreviousCrawlV2,
    parent_start_bytes: Vec<u8>,
}

impl PreparedCrawlContinuationV2 {
    pub fn request(&self) -> &SiteCrawlRequestV2 {
        &self.request
    }

    pub fn parent_start_bytes(&self) -> &[u8] {
        &self.parent_start_bytes
    }

    /// The caller still needs to commit the exact one-use Web admission
    /// before passing these to the existing capture adapter.
    pub fn into_round(self) -> (SiteCrawlRequestV2, VerifiedPreviousCrawlV2) {
        (self.request, self.previous)
    }
}

/// The same native owner's server client, trusted route catalog and private
/// archive; no alternate executor or caller-provided History.
pub struct CrawlCheckpointReaderV2<'a> {
    pub client: &'a Client,
    pub namespace: &'a str,
    pub routes: &'a TrustedRouteCatalog,
    pub archive_root: &'a Path,
}

impl CrawlCheckpointReaderV2<'_> {
    /// Use the caller's preclaim transaction. No authorization is committed
    /// here. The owner must roll it back if verification or admission fails.
    /// The candidate @2 route must be independently installed before this
    /// can succeed; neither this function nor its tests register it.
    pub async fn prepare(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        invocation: &OwnerInvocationV1,
        execution: &TemporalExecutionIdentityV4,
    ) -> Result<PreparedCrawlContinuationV2, SiteCrawlFailureV2> {
        let checked = &invocation.checked_dispatch;
        let source = invocation
            .single_external_payload(&WebSiteCrawlV2::contract(), b"{}")
            .map_err(|_| owner_failure(Lifecycle::InvalidRequest))?;
        let request = decode_crawl_request_v2(source, &checked.scope)
            .map_err(|_| owner_failure(Lifecycle::InvalidRequest))?;
        let reference = request.resume_from.as_ref().ok_or_else(invalid)?;
        let current_run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| owner_failure(Lifecycle::InvalidScope))?;
        if current_run.is_nil() || checked.scope.run_id != current_run.to_string() {
            return Err(owner_failure(Lifecycle::InvalidScope));
        }
        let current = temporal_owner_history::attest_owner_invocation_with_producers(
            self.client,
            self.namespace,
            invocation,
            execution,
            self.routes,
            &[],
        )
        .await
        .map_err(|_| owner_failure(Lifecycle::HistoryUnverified))?;

        let row: CheckpointRow = sqlx::query_as(
            "SELECT previous_run_id,previous_parent_run,previous_child_run,previous_instance,
                    previous_result,previous_sha256,previous_parent_sha256,previous_source_sha256
             FROM pipeline.read_web_crawl_checkpoint_v2($1,$2,$3,$4,$5,$6)",
        )
        .bind(current_run)
        .bind(checked.instance.as_str())
        .bind(&checked.scope.tenant_id)
        .bind(&invocation.parent.run_id)
        .bind(current.parent_start_bytes())
        .bind(source)
        .fetch_one(&mut **tx)
        .await
        .map_err(read_error)?;
        row.verify_locator(current_run, reference)?;

        let parent = TemporalExecutionIdentityV4 {
            workflow_id: operation_dag_parent_workflow_id_v2(&row.previous_run_id.to_string()),
            run_id: row.previous_parent_run.clone(),
        };
        let child = TemporalExecutionIdentityV4 {
            workflow_id: owner_child_workflow_id_v2(&reference.dispatch_key),
            run_id: row.previous_child_run.clone(),
        };
        let observed = temporal_owner_history::attest_completed_owner_v1(
            self.client,
            self.namespace,
            &parent,
            &child,
            self.routes,
        )
        .await
        .map_err(|_| owner_failure(Lifecycle::HistoryUnverified))?;
        let prior_source = checkpoint_input_v2(
            reference,
            observed.invocation(),
            observed.result(),
            &row.previous_result,
            &checked.scope.tenant_id,
        )?;
        let digests: (String, String, String) = sqlx::query_as(
            "SELECT encode(public.digest($1::bytea,'sha256'),'hex'),
                    encode(public.digest($2::bytea,'sha256'),'hex'),
                    encode(public.digest($3::bytea,'sha256'),'hex')",
        )
        .bind(observed.parent_start_bytes())
        .bind(prior_source)
        .bind(&row.previous_result)
        .fetch_one(&mut **tx)
        .await
        .map_err(read_error)?;
        row.verify_observation(
            reference,
            observed.invocation(),
            observed.result(),
            &checked.scope.tenant_id,
            &digests,
        )?;

        let root = self.archive_root.to_owned();
        let tenant = checked.scope.tenant_id.clone();
        let reference = reference.clone();
        let previous = tokio::task::spawn_blocking(move || {
            verify_previous_crawl_v2(&root, &reference, &observed, &row.previous_result, &tenant)
        })
        .await
        .map_err(|_| owner_failure(Lifecycle::ArchiveReadbackFailed))??;
        // A scope change, reduced depth or exhausted frontier must fail
        // BEFORE the caller can attempt to commit a new network permit.
        previous.frontier_for(&request)?;
        Ok(PreparedCrawlContinuationV2 {
            request,
            previous,
            parent_start_bytes: current.parent_start_bytes().to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, BoundArtifactV1, CheckedDispatch, PortId, RunScope,
        OWNER_INVOCATION_SCHEMA_REVISION,
    };
    use std::collections::BTreeMap;

    #[test]
    fn native_checkpoint_compares_sql_scope_digests_and_receipt_bytes() {
        let prior_run = Uuid::new_v4();
        let current_run = Uuid::new_v4();
        let contract = WebSiteCrawlV2::contract();
        let scope = RunScope {
            tenant_id: "tenant-a".into(),
            run_id: prior_run.to_string(),
        };
        let reference = CrawlContinuationRefV2 {
            dispatch_key: "a".repeat(64),
            result_content_hash: owner_content_hash(b"result"),
        };
        let seed = PortId::from("seed");
        let sources = PortId::from("sources");
        let input = OwnerInvocationV1 {
            schema_revision: OWNER_INVOCATION_SCHEMA_REVISION,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "parent-run".into(),
            },
            checked_dispatch: CheckedDispatch {
                plan_hash: "plan".into(),
                scope: scope.clone(),
                instance: "crawl".into(),
                operation: contract.reference.clone(),
                owner: contract.owner,
                effects: contract.effects,
                idempotency: contract.idempotency,
                input_hash: "b".repeat(64),
                execution_key: reference.dispatch_key.clone(),
            },
            command_bytes: b"{}".to_vec(),
            bound_inputs: BTreeMap::from([(
                seed.clone(),
                BoundArtifactV1 {
                    artifact_id: "seed".into(),
                    source: ArtifactBinding::External {
                        artifact: "seed".into(),
                    },
                    artifact: AdmittedArtifactV1 {
                        schema: contract.inputs[&seed].clone(),
                        scope: scope.clone(),
                        provenance: "test".into(),
                        payload: b"request".to_vec(),
                    },
                    produced_evidence: None,
                },
            )]),
        };
        let mut row = CheckpointRow {
            previous_run_id: prior_run,
            previous_parent_run: "parent-run".into(),
            previous_child_run: "child-run".into(),
            previous_instance: "crawl".into(),
            previous_result: b"result".to_vec(),
            previous_sha256: "c".repeat(64),
            previous_parent_sha256: "d".repeat(64),
            previous_source_sha256: "e".repeat(64),
        };
        let result = OwnerResultV1 {
            dispatch_execution_key: reference.dispatch_key.clone(),
            outputs: BTreeMap::from([(
                sources.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&sources].clone(),
                    scope,
                    provenance: "test".into(),
                    payload: row.previous_result.clone(),
                },
            )]),
            receipt_bytes: encode_web_owner_receipt_v1(
                &reference.dispatch_key,
                &contract.reference,
                &row.previous_sha256,
                &row.previous_result,
            )
            .unwrap(),
        };
        let digests = (
            row.previous_parent_sha256.clone(),
            row.previous_source_sha256.clone(),
            row.previous_sha256.clone(),
        );
        let check = |row: &CheckpointRow, input: &OwnerInvocationV1, result: &OwnerResultV1| {
            row.verify_observation(&reference, input, result, "tenant-a", &digests)
                .is_ok()
        };
        assert!(row.verify_locator(current_run, &reference).is_ok());
        assert!(row.verify_locator(prior_run, &reference).is_err());
        assert!(check(&row, &input, &result));
        for wrong in [
            ("f".repeat(64), digests.1.clone(), digests.2.clone()),
            (digests.0.clone(), "f".repeat(64), digests.2.clone()),
            (digests.0.clone(), digests.1.clone(), "f".repeat(64)),
        ] {
            assert!(row
                .verify_observation(&reference, &input, &result, "tenant-a", &wrong)
                .is_err());
        }
        row.previous_instance = "elsewhere".into();
        assert!(!check(&row, &input, &result));
        row.previous_instance = "crawl".into();
        row.previous_parent_run = "different-parent".into();
        assert!(!check(&row, &input, &result));
        row.previous_parent_run = "parent-run".into();
        row.previous_run_id = current_run;
        assert!(!check(&row, &input, &result));
        row.previous_run_id = prior_run;
        let mut wrong_input = input.clone();
        wrong_input.checked_dispatch.scope.tenant_id = "other".into();
        assert!(!check(&row, &wrong_input, &result));
        let mut wrong = result.clone();
        wrong.receipt_bytes.push(b' ');
        assert!(!check(&row, &input, &wrong));
        let mut wrong = result.clone();
        wrong.receipt_bytes = encode_web_owner_receipt_v1(
            &reference.dispatch_key,
            &contract.reference,
            &"f".repeat(64),
            &row.previous_result,
        )
        .unwrap();
        assert!(!check(&row, &input, &wrong));
        row.previous_result.push(b' ');
        assert!(row.verify_locator(current_run, &reference).is_err());
        assert!(!check(&row, &input, &result));
    }
}
