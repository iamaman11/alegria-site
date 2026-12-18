//! Reassemble under the site lock. Validate and project in Rust before making
//! any page visible. A replay can return the original receipt without parts.
use crate::knowledge_schema_store::{db_error, KnowledgeSchemaRun};
use crate::site_architecture::check_receipt;
use planning_contracts::site_architecture::{PageIdentity, PlanChange};
use planning_contracts::site_plan_upload::{checksum, PlanUpload, UploadAction, UploadReceipt};
use serde::Deserialize;
use sqlx::{types::Json, PgPool, Postgres, Transaction};
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Prepared { changes: PlanChange },
    Done(UploadReceipt),
}

async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    run: &KnowledgeSchemaRun<'_>,
    key: &str,
    projection: Option<&[PageIdentity]>,
) -> Result<Reply, Failure> {
    let Json(reply) =
        sqlx::query_scalar("SELECT pipeline.upload_site_plan_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(key)
            .bind(run.instance)
            .bind(projection.map(Json))
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
    Ok(reply)
}

pub async fn upload_site_plan(
    pool: &PgPool,
    request: &PlanUpload,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<UploadReceipt, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let mut reply = apply(&mut tx, &run, key, None).await?;
    if let Reply::Prepared { changes } = reply {
        if !matches!(request.action, UploadAction::Commit { .. })
            || changes.site_key != request.site_key
            || changes.expected_revision != request.expected_revision
        {
            return Err(Failure::ReceiptInvalid);
        }
        let projection = changes.projection(run.tenant_id)?;
        reply = apply(&mut tx, &run, key, Some(&projection)).await?;
    }
    let Reply::Done(receipt) = reply else {
        return Err(Failure::ReceiptInvalid);
    };
    match (&request.action, &receipt) {
        (
            UploadAction::Part { index, .. },
            UploadReceipt::Staged {
                upload_id,
                index: stored,
                checksum: hash,
            },
        ) if upload_id == &request.upload_id && index == stored && checksum(hash) => {}
        (UploadAction::Commit { .. }, UploadReceipt::Committed { revision })
            if revision.route.is_none() =>
        {
            check_receipt(
                revision,
                run.tenant_id,
                &request.site_key,
                request.expected_revision,
                key,
            )?;
        }
        _ => return Err(Failure::ReceiptInvalid),
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}
