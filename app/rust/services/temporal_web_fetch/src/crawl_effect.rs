//! Native candidate @2 effect lifecycle. The composition root supplies
//! authenticated History, the trusted archive and the existing owner DB.
//! No route is exported or installed by this module.

use std::collections::BTreeMap;

use operation_protocol::{
    enforce_json_budget, AdmittedArtifactV1, Operation, OwnerInvocationV1, OwnerResultV1,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use web_fetch_contracts::operation_owner_schema_json::{
    decode_crawl_checkpoint_v2, decode_crawl_request_v2, encode_crawl_result_v2,
    encode_web_owner_receipt_v1,
};
use web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1;
use web_fetch_contracts::site_crawl::{
    OperatorSiteCrawlPolicyV1, SiteCrawlFailureV1, SiteCrawlFailureV2, SiteCrawlRequestV2,
    WebSiteCrawlV2,
};
use web_fetch_contracts::WebOwnerLifecycleFailureV1 as Lifecycle;

use temporal_web_fetch::checkpoint::CrawlCheckpointReaderV2;
use temporal_web_fetch::{archive, crawl};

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

#[derive(Default, sqlx::FromRow)]
struct EffectRow {
    state: String,
    send_permit: Option<Uuid>,
    result: Option<Vec<u8>>,
    result_hash: Option<String>,
    allowed_hosts: Option<Vec<String>>,
    max_response_bytes: Option<i32>,
    max_redirects: Option<i16>,
    timeout_seconds: Option<i16>,
    max_pages: Option<i16>,
    max_depth: Option<i16>,
    max_total_bytes: Option<i32>,
    max_total_seconds: Option<i16>,
}

#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    Unclaimed,
    Confirmed(Vec<u8>, String),
    Uncertain,
}

impl EffectRow {
    fn recovery(self) -> Result<Recovery, SiteCrawlFailureV2> {
        if self.send_permit.is_some()
            || self.allowed_hosts.is_some()
            || self.max_response_bytes.is_some()
            || self.max_redirects.is_some()
            || self.timeout_seconds.is_some()
            || self.max_pages.is_some()
            || self.max_depth.is_some()
            || self.max_total_bytes.is_some()
            || self.max_total_seconds.is_some()
        {
            return Err(owner_failure(Lifecycle::ReceiptInvalid));
        }
        match (self.state.as_str(), self.result, self.result_hash) {
            ("unclaimed", None, None) => Ok(Recovery::Unclaimed),
            ("confirmed", Some(bytes), Some(sha)) if !bytes.is_empty() => {
                Ok(Recovery::Confirmed(bytes, sha))
            }
            ("uncertain", None, None) => Ok(Recovery::Uncertain),
            _ => Err(owner_failure(Lifecycle::ReceiptInvalid)),
        }
    }

    fn claim(
        self,
        request: &SiteCrawlRequestV2,
    ) -> Result<(Uuid, OperatorSiteCrawlPolicyV1), SiteCrawlFailureV2> {
        let denied = || owner_failure(Lifecycle::PolicyDenied);
        if self.state != "started" || self.result.is_some() || self.result_hash.is_some() {
            return Err(owner_failure(Lifecycle::AdmissionDenied));
        }
        let permit = self
            .send_permit
            .filter(|nonce| !nonce.is_nil())
            .ok_or_else(denied)?;
        let policy = OperatorSiteCrawlPolicyV1 {
            fetch: OperatorFetchPolicyV1 {
                authorized_tenant_id: request.crawl.seed.tenant_id.clone(),
                allowed_hosts: self.allowed_hosts.ok_or_else(denied)?.into_iter().collect(),
                max_response_bytes: u32::try_from(self.max_response_bytes.ok_or_else(denied)?)
                    .map_err(|_| denied())?,
                max_redirects: u8::try_from(self.max_redirects.ok_or_else(denied)?)
                    .map_err(|_| denied())?,
                timeout_seconds: u8::try_from(self.timeout_seconds.ok_or_else(denied)?)
                    .map_err(|_| denied())?,
            },
            max_pages: u16::try_from(self.max_pages.ok_or_else(denied)?).map_err(|_| denied())?,
            max_depth: u8::try_from(self.max_depth.ok_or_else(denied)?).map_err(|_| denied())?,
            max_total_bytes: u32::try_from(self.max_total_bytes.ok_or_else(denied)?)
                .map_err(|_| denied())?,
            max_total_seconds: u16::try_from(self.max_total_seconds.ok_or_else(denied)?)
                .map_err(|_| denied())?,
        };
        policy.authorize(&request.crawl).map_err(|_| denied())?;
        Ok((permit, policy))
    }
}

/// Candidate native entrypoint; it is deliberately not yet wired into
/// the installed @1 worker or exported catalog. It runs the same native
/// crawl capture and immutable receipt path, not an alternate executor.
pub struct CrawlEffectV2<'a> {
    pub pool: &'a PgPool,
    pub checkpoint: CrawlCheckpointReaderV2<'a>,
    pub routes: &'a TrustedRouteCatalog,
}

struct ExactStart<'a> {
    run: Uuid,
    invocation: &'a OwnerInvocationV1,
    execution: &'a TemporalExecutionIdentityV4,
    parent_bytes: &'a [u8],
    source: &'a [u8],
}

impl ExactStart<'_> {
    async fn effect(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        claim: bool,
    ) -> Result<EffectRow, SiteCrawlFailureV2> {
        let checked = &self.invocation.checked_dispatch;
        sqlx::query_as(
            "SELECT * FROM pipeline.begin_web_crawl_effect_v2($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(self.run)
        .bind(checked.instance.as_str())
        .bind(&checked.scope.tenant_id)
        .bind(&self.invocation.parent.run_id)
        .bind(&self.execution.run_id)
        .bind(&checked.execution_key)
        .bind(self.parent_bytes)
        .bind(self.source)
        .bind(claim)
        .fetch_one(&mut **tx)
        .await
        .map_err(read_error)
    }
}

impl CrawlEffectV2<'_> {
    async fn result_sha(&self, bytes: &[u8]) -> Result<String, SiteCrawlFailureV2> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(self.pool)
            .await
            .map_err(read_error)
    }

    async fn result(
        &self,
        invocation: &OwnerInvocationV1,
        source: &[u8],
        payload: Vec<u8>,
        sha: &str,
    ) -> Result<OwnerResultV1, SiteCrawlFailureV2> {
        if self.result_sha(&payload).await? != sha {
            return Err(owner_failure(Lifecycle::ReceiptConflict));
        }
        let (request, inventory) = decode_crawl_checkpoint_v2(source, &payload)
            .map_err(|_| owner_failure(Lifecycle::ResultInvalid))?;
        inventory.validate_round(&request)?;
        let root = self.checkpoint.archive_root.to_owned();
        tokio::task::spawn_blocking(move || {
            crawl::verify_crawl_page_evidence_v2(&root, &inventory)
        })
        .await
        .map_err(|_| owner_failure(Lifecycle::ArchiveReadbackFailed))??;
        let checked = &invocation.checked_dispatch;
        let (port, schema) = WebSiteCrawlV2::contract()
            .outputs
            .into_iter()
            .next()
            .ok_or_else(|| owner_failure(Lifecycle::ResultInvalid))?;
        let receipt_bytes =
            encode_web_owner_receipt_v1(&checked.execution_key, &checked.operation, sha, &payload)
                .map_err(|_| owner_failure(Lifecycle::ReceiptInvalid))?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port,
                AdmittedArtifactV1 {
                    schema,
                    scope: checked.scope.clone(),
                    provenance: format!("web.owner:{}", checked.execution_key),
                    payload,
                },
            )]),
            receipt_bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "Web owner result")
            .map_err(|_| owner_failure(Lifecycle::ResultTooLarge))?;
        result
            .verify_integrity(checked, self.routes)
            .map_err(|_| owner_failure(Lifecycle::ResultInvalid))?;
        Ok(result)
    }

    /// The initial SQL probe precedes the live policy and previous-round
    /// read. A committed result recovers without renewed egress authority;
    /// an uncertain attempt cannot enter the capture branch.
    pub async fn execute(
        &self,
        invocation: &OwnerInvocationV1,
        execution: &TemporalExecutionIdentityV4,
    ) -> Result<OwnerResultV1, SiteCrawlFailureV2> {
        invocation
            .verify_integrity(self.routes)
            .map_err(|_| owner_failure(Lifecycle::HistoryUnverified))?;
        let checked = &invocation.checked_dispatch;
        let source = invocation
            .single_external_payload(&WebSiteCrawlV2::contract(), b"{}")
            .map_err(|_| owner_failure(Lifecycle::InvalidRequest))?;
        let request = decode_crawl_request_v2(source, &checked.scope)
            .map_err(|_| owner_failure(Lifecycle::InvalidRequest))?;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| owner_failure(Lifecycle::InvalidScope))?;
        if run.is_nil() || checked.scope.run_id != run.to_string() {
            return Err(owner_failure(Lifecycle::InvalidScope));
        }
        let proof = self
            .checkpoint
            .history
            .attest_external_invocation(invocation, execution)
            .await
            .map_err(|_| owner_failure(Lifecycle::HistoryUnverified))?;
        let exact = ExactStart {
            run,
            invocation,
            execution,
            parent_bytes: proof.parent_start_bytes(),
            source,
        };
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        match exact.effect(&mut tx, false).await?.recovery()? {
            Recovery::Confirmed(bytes, sha) => {
                tx.rollback().await.map_err(read_error)?;
                return self.result(invocation, source, bytes, &sha).await;
            }
            Recovery::Uncertain => return Err(owner_failure(Lifecycle::OutcomeUnknown)),
            Recovery::Unclaimed => {}
        }

        // All of this remains before the durable one-use send permit.
        let root = self.checkpoint.archive_root.to_owned();
        tokio::task::spawn_blocking(move || archive::check_archive_root(&root))
            .await
            .map_err(|_| owner_failure(Lifecycle::ArchiveUnavailable))?
            .map_err(|_| owner_failure(Lifecycle::ArchiveUnavailable))?;
        let previous = if request.resume_from.is_some() {
            let prepared = self
                .checkpoint
                .prepare(&mut tx, invocation, execution)
                .await?;
            if prepared.request() != &request || prepared.parent_start_bytes() != exact.parent_bytes
            {
                return Err(owner_failure(Lifecycle::HistoryUnverified));
            }
            Some(prepared.into_round().1)
        } else {
            None
        };
        let (permit, policy) = exact.effect(&mut tx, true).await?.claim(&request)?;
        tx.commit().await.map_err(read_error)?;

        // No network before commit; no capture for confirmed/uncertain.
        let root = self.checkpoint.archive_root.to_owned();
        let captured = tokio::task::spawn_blocking(move || match previous {
            Some(previous) => {
                crawl::continue_admitted_site_inventory_v2(request, previous, &policy, &root)
            }
            None => {
                crawl::capture_admitted_site_inventory_and_persist_v2(request.crawl, &policy, &root)
            }
        })
        .await
        .map_err(|_| owner_failure(Lifecycle::OutcomeUnknown))??;
        let payload = encode_crawl_result_v2(&captured)?;
        let sha = self.result_sha(&payload).await?;
        let result = self
            .result(invocation, source, payload.clone(), &sha)
            .await?;
        let mut confirmation = self.pool.begin().await.map_err(read_error)?;
        let stored: String =
            sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
                .bind(&checked.execution_key)
                .bind(permit)
                .bind(payload)
                .fetch_one(&mut *confirmation)
                .await
                .map_err(read_error)?;
        if stored != sha {
            return Err(owner_failure(Lifecycle::ReceiptConflict));
        }
        confirmation.commit().await.map_err(read_error)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_claim_requires_exact_policy_and_nonce() {
        use std::collections::BTreeSet;
        use web_fetch_contracts::site_crawl::SiteCrawlRequestV1;
        use web_fetch_contracts::WebFetchRequestV1;

        let request = SiteCrawlRequestV2 {
            crawl: SiteCrawlRequestV1 {
                seed: WebFetchRequestV1 {
                    tenant_id: "tenant-a".into(),
                    source_url: "https://example.org/".into(),
                    allowed_hosts: BTreeSet::from(["example.org".into()]),
                    max_response_bytes: 1024,
                    max_redirects: 1,
                    timeout_seconds: 5,
                },
                max_pages: 2,
                max_depth: 1,
                max_total_bytes: 2048,
                max_total_seconds: 10,
            },
            resume_from: None,
        };
        let row = || EffectRow {
            state: "started".into(),
            send_permit: Some(Uuid::new_v4()),
            allowed_hosts: Some(vec!["example.org".into()]),
            max_response_bytes: Some(1024),
            max_redirects: Some(1),
            timeout_seconds: Some(5),
            max_pages: Some(2),
            max_depth: Some(1),
            max_total_bytes: Some(2048),
            max_total_seconds: Some(10),
            ..Default::default()
        };
        assert!(row().claim(&request).is_ok());
        let mut missing = row();
        missing.send_permit = None;
        assert!(missing.claim(&request).is_err());
        let mut nil = row();
        nil.send_permit = Some(Uuid::nil());
        assert!(nil.claim(&request).is_err());
        let mut wrong_host = row();
        wrong_host.allowed_hosts = Some(vec!["other.example.org".into()]);
        assert!(wrong_host.claim(&request).is_err());
        let mut wrong_budget = row();
        wrong_budget.max_pages = Some(1);
        assert!(wrong_budget.claim(&request).is_err());
        let mut old = row();
        old.state = "confirmed".into();
        assert!(old.claim(&request).is_err());
    }

    #[test]
    fn recovery_never_accepts_a_send_permit_or_policy() {
        for (state, expected) in [
            ("unclaimed", Recovery::Unclaimed),
            ("uncertain", Recovery::Uncertain),
        ] {
            assert_eq!(
                EffectRow {
                    state: state.into(),
                    ..Default::default()
                }
                .recovery()
                .unwrap(),
                expected
            );
            assert!(EffectRow {
                state: state.into(),
                send_permit: Some(Uuid::new_v4()),
                ..Default::default()
            }
            .recovery()
            .is_err());
        }
        assert_eq!(
            EffectRow {
                state: "confirmed".into(),
                result: Some(b"receipt".to_vec()),
                result_hash: Some("a".repeat(64)),
                ..Default::default()
            }
            .recovery()
            .unwrap(),
            Recovery::Confirmed(b"receipt".to_vec(), "a".repeat(64))
        );
        assert!(EffectRow {
            state: "confirmed".into(),
            result: Some(b"receipt".to_vec()),
            result_hash: Some("a".repeat(64)),
            max_pages: Some(1),
            ..Default::default()
        }
        .recovery()
        .is_err());
        assert!(EffectRow {
            state: "started".into(),
            send_permit: Some(Uuid::new_v4()),
            ..Default::default()
        }
        .recovery()
        .is_err());
    }
}
