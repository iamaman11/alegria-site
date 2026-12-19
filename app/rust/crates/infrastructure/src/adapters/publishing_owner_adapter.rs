//! SQL and runtime adapter for the native Publishing Temporal owner.
//! Workflow code has no access to SQL statements or mutable provider DTOs.
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use operation_protocol::{
    OperationRef, OwnerInvocationV1, OwnerResultV1, PortId, TemporalExecutionIdentityV4,
};
#[cfg(target_os = "linux")]
use seo_steps::publishing_operations::astro_snapshot::pinned::{
    BuildReceipt, PreviewReceipt, PreviewRequest, SnapshotRef,
};
use seo_steps::publishing_operations::{
    publishing_start_source_bytes, PreparedPublishingEffectV1, PublishingEffectOutputV1,
    PublishingFailureV1 as F, PublishingStartAuthorityV1,
};
use sqlx::{types::Json, PgPool};
use uuid::Uuid;

use super::sqlx_seo_cms_adapter::{
    execute_native_publication_runtime, parse_astro_destinations, recover_astro_site_journal,
    AstroPublicationDestination, NativeCloudflareStaticDelivery,
};

#[derive(Debug)]
pub enum PublishingOwnerError {
    AuthorityPending,
    StoragePending,
    Failure(F),
}

impl From<F> for PublishingOwnerError {
    fn from(value: F) -> Self {
        Self::Failure(value)
    }
}

// A lost PostgreSQL response is not a denied grant. In particular, COMMIT
// may have succeeded before its acknowledgement was lost. The next Activity
// must re-enter the exact persisted owner fence and read the original result.
fn transient_storage_sqlstate(code: Option<&str>) -> bool {
    code.is_some_and(|code| code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03"))
}

fn sql_error(error: sqlx::Error) -> PublishingOwnerError {
    let code = error.as_database_error().and_then(|error| error.code());
    tracing::warn!(
        sqlstate = code.as_deref().unwrap_or("unavailable"),
        "publication owner SQL rejected"
    );
    if matches!(&error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
        || transient_storage_sqlstate(code.as_deref())
    {
        PublishingOwnerError::StoragePending
    } else if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01" | "55P03")) {
        PublishingOwnerError::AuthorityPending
    } else {
        F::AuthorityMissing.into()
    }
}

pub enum PublishingOwnerDecision {
    First(PublishingStartAuthorityV1, Uuid),
    Reconcile(PublishingStartAuthorityV1, Uuid),
    Confirmed(Box<OwnerResultV1>),
    Uncertain,
}

pub struct PublishingOwnerAdapter {
    authority_pool: PgPool,
    runtime_pool: PgPool,
    root: PathBuf,
    destinations: Vec<AstroPublicationDestination>,
}

impl PublishingOwnerAdapter {
    pub async fn from_env() -> Result<Self> {
        let root = PathBuf::from(
            std::env::var_os("SEO_STATIC_RELEASE_ROOT").context("release root required")?,
        );
        let root_meta = std::fs::symlink_metadata(&root)?;
        ensure!(
            root.is_absolute() && root_meta.is_dir() && !root_meta.file_type().is_symlink(),
            "invalid immutable release root"
        );
        let raw = match std::env::var("SEO_STATIC_SITE_DESTINATIONS_JSON") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => "[]".into(),
            Err(error) => return Err(error.into()),
        };
        let destinations = parse_astro_destinations(&raw).map_err(anyhow::Error::msg)?;
        let path = PathBuf::from(
            std::env::var_os("PUBLISHING_AUTHORITY_DATABASE_URL_FILE")
                .context("independent authority DSN file required")?,
        );
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::symlink_metadata(&path)?;
        ensure!(
            meta.is_file()
                && !meta.file_type().is_symlink()
                && meta.permissions().mode() & 0o077 == 0
                && meta.len() <= 16384,
            "Publishing authority DSN file must be private"
        );
        let dsn = std::fs::read_to_string(path).context("read Publishing authority DSN")?;
        let dsn = dsn.trim_end_matches(['\r', '\n']);
        ensure!(
            !dsn.is_empty() && dsn.trim() == dsn && !dsn.contains(['\r', '\n']),
            "malformed Publishing authority DSN"
        );
        let authority_pool = PgPool::connect(dsn)
            .await
            .map_err(|_| anyhow::anyhow!("Publishing authority database unavailable"))?;
        // Do not call a private helper through the restricted LOGIN. Inspect
        // its role and narrow executable privileges through pg_catalog.
        let rights: bool = sqlx::query_scalar(
            "SELECT current_user=session_user AND EXISTS(
              SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
              AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
              AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
              AND has_function_privilege(current_user,'pipeline.begin_publishing_owner_v1(uuid,text,text,text,bytea,text,jsonb)','EXECUTE')
              AND has_function_privilege(current_user,'pipeline.confirm_publishing_owner_v1(uuid,text,uuid,bytea)','EXECUTE')
              AND NOT has_any_column_privilege(current_user,'pipeline.publishing_owner_attempts_v1','SELECT')
              AND NOT has_any_column_privilege(current_user,'pipeline.publishing_owner_results_v1','SELECT')
              AND NOT has_any_column_privilege(current_user,'pipeline.cms_review_receipts_v1','SELECT')
              AND NOT has_function_privilege(current_user,'pipeline.require_publishing_start_v1(uuid,text,bytea,text,jsonb)','EXECUTE')",
        ).fetch_one(&authority_pool).await?;
        ensure!(
            rights,
            "restricted Publishing authority role not provisioned"
        );
        let runtime_pool = PgPool::connect(&std::env::var("DATABASE_URL")?)
            .await
            .map_err(|_| anyhow::anyhow!("Publishing runtime database unavailable"))?;
        let authority_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&authority_pool)
            .await?;
        let runtime_login: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&runtime_pool)
            .await?;
        ensure!(
            authority_login != runtime_login,
            "Publishing authority must be separate from trusted runtime"
        );
        for destination in &destinations {
            let delivery = NativeCloudflareStaticDelivery::new(&destination.origin);
            if let Err(error) =
                recover_astro_site_journal(&runtime_pool, &root, destination, &delivery).await
            {
                tracing::warn!(
                    site_key = %destination.scope.site_key,
                    reason = %error,
                    "site publication journal remains unresolved"
                );
            }
        }
        Ok(Self {
            authority_pool,
            runtime_pool,
            root,
            destinations,
        })
    }

    #[cfg(target_os = "linux")]
    fn astro_destination(
        &self,
        tenant: &str,
        context: &str,
        scope: &seo_steps::publishing_operations::SiteDesignScopeV1,
    ) -> Result<&AstroPublicationDestination, PublishingOwnerError> {
        self.destinations
            .iter()
            .find(|destination| destination.matches(tenant, context, scope))
            .ok_or_else(|| F::AuthorityMissing.into())
    }

    pub async fn begin(
        &self,
        run: Uuid,
        invocation: &OwnerInvocationV1,
        execution: &TemporalExecutionIdentityV4,
        parent_start_bytes: &[u8],
    ) -> Result<PublishingOwnerDecision, PublishingOwnerError> {
        let sources = publishing_start_source_bytes(invocation)?;
        let checked = &invocation.checked_dispatch;
        // Exact node identity is required for installed-policy media. Other
        // publication effects still have their existing single-node admission.
        let authority_sources = if matches!(
            checked.operation.id.as_str(),
            "media.asset.inspect"
                | "media.asset.materialize"
                | "media.asset.rendition"
                | "publishing.astro.build"
                | "publishing.preview.build"
                | "publishing.preview.read"
                | "quality.browser.observe_private"
                | "publishing.release.prepare"
                | "publishing.release.check_astro"
                | "publishing.release.deliver_astro"
                | "publishing.release.verify_astro"
        ) {
            serde_json::json!({"instance": checked.instance.as_str(), "ports": &sources})
        } else {
            serde_json::to_value(&sources).map_err(|_| F::ContentMismatch)?
        };
        let mut tx = self.authority_pool.begin().await.map_err(sql_error)?;
        let (Json(authority), permit, stored, digest, reconcile_only): (
            Json<PublishingStartAuthorityV1>,
            Option<Uuid>,
            Option<Vec<u8>>,
            Option<String>,
            bool,
        ) = sqlx::query_as(
            "SELECT * FROM pipeline.begin_publishing_owner_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(parent_start_bytes)
        .bind(checked.operation.id.as_str())
        .bind(Json(&authority_sources))
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_error)?;
        authority.verify(invocation).map_err(|failure| {
            tracing::warn!(?failure, "publication owner exact authority mismatch");
            failure
        })?;
        let readback_context = authority.context_key.clone();
        let decision = match (permit, stored, digest, reconcile_only) {
            (Some(permit), None, None, false) if !permit.is_nil() => {
                PublishingOwnerDecision::First(authority, permit)
            }
            (Some(permit), None, None, true)
                if !permit.is_nil()
                    && matches!(
                        checked.operation.id.as_str(),
                        "publishing.release.deliver_astro" | "publishing.release.verify_astro"
                    ) =>
            {
                PublishingOwnerDecision::Reconcile(authority, permit)
            }
            (None, Some(bytes), Some(expected), false) => {
                let actual: String =
                    sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                        .bind(&bytes)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(sql_error)?;
                if actual != expected {
                    return Err(F::ContentMismatch.into());
                }
                let result = serde_json::from_slice::<OwnerResultV1>(&bytes)
                    .map_err(|_| F::ContentMismatch)?;
                PublishingOwnerDecision::Confirmed(Box::new(result))
            }
            (None, None, None, false) => PublishingOwnerDecision::Uncertain,
            _ => return Err(F::IdentityMismatch.into()),
        };
        tx.commit().await.map_err(sql_error)?;
        if checked.operation.id.as_str() == "media.asset.materialize" {
            if let PublishingOwnerDecision::Confirmed(result) = &decision {
                use seo_steps::publishing_operations::media_asset::{
                    MediaManifestV1, SiteMediaSourceV2,
                };
                let output = result
                    .outputs
                    .get(&PortId::from("output"))
                    .ok_or(F::ContentMismatch)?;
                let manifest: MediaManifestV1 =
                    serde_json::from_slice(&output.payload).map_err(|_| F::ContentMismatch)?;
                let request: SiteMediaSourceV2 = serde_json::from_slice(
                    sources
                        .get(&PortId::from("input"))
                        .ok_or(F::ContentMismatch)?,
                )
                .map_err(|_| F::ContentMismatch)?;
                if request.site.context() != readback_context
                    || !request.site.valid_for(&checked.scope.tenant_id)
                    || manifest.inspection.content_hash != request.source.content_hash
                    || manifest.inspection.byte_length != request.source.byte_length
                {
                    return Err(F::ContentMismatch.into());
                }
                let root = self.root.clone();
                let tenant = checked.scope.tenant_id.clone();
                let readback_context = readback_context.clone();
                tokio::task::spawn_blocking(move || {
                    super::media_asset_adapter::verify_manifest(
                        &root,
                        &tenant,
                        &readback_context,
                        &manifest,
                    )
                })
                .await
                .map_err(|_| F::StorageUnavailable)??;
            }
        } else if checked.operation.id.as_str() == "media.asset.rendition" {
            if let PublishingOwnerDecision::Confirmed(result) = &decision {
                use seo_steps::publishing_operations::media_asset::{
                    ImageRenditionRequestV1, ImageRenditionV1,
                };
                let output = result
                    .outputs
                    .get(&PortId::from("output"))
                    .ok_or(F::ContentMismatch)?;
                let bytes = sources
                    .get(&PortId::from("input"))
                    .ok_or(F::ContentMismatch)?;
                let (request, rendition): (ImageRenditionRequestV1, ImageRenditionV1) =
                    match checked.operation.revision {
                        1 => (
                            serde_json::from_slice(bytes).map_err(|_| F::ContentMismatch)?,
                            serde_json::from_slice(&output.payload)
                                .map_err(|_| F::ContentMismatch)?,
                        ),
                        2 => {
                            use seo_steps::publishing_operations::media_asset::{
                                AssetVariantManifest, VariantRequest,
                            };
                            let input: VariantRequest =
                                serde_json::from_slice(bytes).map_err(|_| F::ContentMismatch)?;
                            let output: AssetVariantManifest =
                                serde_json::from_slice(&output.payload)
                                    .map_err(|_| F::ContentMismatch)?;
                            if input.asset_key != output.asset_key
                                || input.asset_revision != output.asset_revision
                            {
                                return Err(F::ContentMismatch.into());
                            }
                            (input.transform, output.image)
                        }
                        _ => return Err(F::ContentMismatch.into()),
                    };
                if rendition.request != request || request.site.context() != readback_context {
                    return Err(F::ContentMismatch.into());
                }
                rendition
                    .validate_identity(&checked.scope.tenant_id)
                    .map_err(F::from)?;
                let root = self.root.clone();
                let tenant = checked.scope.tenant_id.clone();
                let readback_context = readback_context.clone();
                tokio::task::spawn_blocking(move || {
                    for manifest in [&rendition.request.original, &rendition.rendition] {
                        super::media_asset_adapter::verify_manifest(
                            &root,
                            &tenant,
                            &readback_context,
                            manifest,
                        )?;
                    }
                    Ok::<(), F>(())
                })
                .await
                .map_err(|_| F::StorageUnavailable)??;
            }
        }
        #[cfg(target_os = "linux")]
        if checked.operation.id.as_str() == "publishing.preview.build" {
            if let PublishingOwnerDecision::Confirmed(result) = &decision {
                use seo_steps::publishing_operations::astro_snapshot::{
                    AstroBuildRequestV1, PrivateAstroCandidateV1,
                };
                let output = result
                    .outputs
                    .get(&PortId::from("output"))
                    .ok_or(F::ContentMismatch)?;
                let candidate: PrivateAstroCandidateV1 =
                    serde_json::from_slice(&output.payload).map_err(|_| F::ContentMismatch)?;
                let request: AstroBuildRequestV1 = serde_json::from_slice(
                    sources
                        .get(&PortId::from("input"))
                        .ok_or(F::ContentMismatch)?,
                )
                .map_err(|_| F::ContentMismatch)?;
                if candidate.selection != request {
                    return Err(F::ContentMismatch.into());
                }
                let work =
                    super::astro_build_adapter::private_work(&self.root, &checked.execution_key)?;
                let tenant = checked.scope.tenant_id.clone();
                tokio::task::spawn_blocking(move || {
                    super::astro_build_adapter::verify_private_candidate(&work, &tenant, &candidate)
                })
                .await
                .map_err(|_| F::StorageUnavailable)??;
            }
        }
        #[cfg(target_os = "linux")]
        if let PublishingOwnerDecision::Confirmed(result) = &decision {
            match (checked.operation.id.as_str(), checked.operation.revision) {
                ("publishing.astro.build", 1) | ("publishing.preview.read", 2) => {
                    let input = sources
                        .get(&PortId::from("input"))
                        .ok_or(F::ContentMismatch)?;
                    let bytes = &result
                        .outputs
                        .get(&PortId::from("output"))
                        .ok_or(F::ContentMismatch)?
                        .payload;
                    if checked.operation.id.as_str() == "publishing.astro.build" {
                        let pin: SnapshotRef =
                            serde_json::from_slice(input).map_err(|_| F::ContentMismatch)?;
                        let receipt: BuildReceipt =
                            serde_json::from_slice(bytes).map_err(|_| F::ContentMismatch)?;
                        if pin != receipt.snapshot {
                            return Err(F::ContentMismatch.into());
                        }
                        let work = super::astro_build_adapter::private_work(
                            &self.root,
                            &checked.execution_key,
                        )?;
                        let tenant = checked.scope.tenant_id.clone();
                        tokio::task::spawn_blocking(move || {
                            super::astro_build_adapter::verify_pinned(&work, &tenant, &receipt)
                        })
                        .await
                        .map_err(|_| F::StorageUnavailable)??;
                    } else {
                        let request: PreviewRequest =
                            serde_json::from_slice(input).map_err(|_| F::ContentMismatch)?;
                        let stored: PreviewReceipt =
                            serde_json::from_slice(bytes).map_err(|_| F::ContentMismatch)?;
                        if self
                            .preview(
                                &checked.scope.tenant_id,
                                &readback_context,
                                &request,
                                Some(&stored),
                            )
                            .await?
                            != stored
                        {
                            return Err(F::ReadbackMismatch.into());
                        }
                    }
                }
                _ => {}
            }
        }
        #[cfg(target_os = "linux")]
        if checked.operation.id.as_str() == "publishing.preview.read"
            && checked.operation.revision == 1
        {
            if let PublishingOwnerDecision::Confirmed(result) = &decision {
                use seo_steps::publishing_operations::astro_snapshot::{
                    PrivateAstroPageReadV1, PrivateAstroPageV1,
                };
                let request: PrivateAstroPageReadV1 = serde_json::from_slice(
                    sources
                        .get(&PortId::from("input"))
                        .ok_or(F::ContentMismatch)?,
                )
                .map_err(|_| F::ContentMismatch)?;
                let stored: PrivateAstroPageV1 = serde_json::from_slice(
                    &result
                        .outputs
                        .get(&PortId::from("output"))
                        .ok_or(F::ContentMismatch)?
                        .payload,
                )
                .map_err(|_| F::ContentMismatch)?;
                if self
                    .read_astro_page(&checked.scope.tenant_id, &readback_context, &request)
                    .await?
                    != stored
                {
                    return Err(F::ReadbackMismatch.into());
                }
            }
        }
        #[cfg(target_os = "linux")]
        if checked.operation.id.as_str() == "publishing.release.prepare" {
            if let PublishingOwnerDecision::Confirmed(result) = &decision {
                use seo_steps::publishing_operations::astro_snapshot::{
                    AstroCandidateReferenceV1, PreparedAstroReleaseV1,
                };
                let request: AstroCandidateReferenceV1 = serde_json::from_slice(
                    sources
                        .get(&PortId::from("input"))
                        .ok_or(F::ContentMismatch)?,
                )
                .map_err(|_| F::ContentMismatch)?;
                let prepared: PreparedAstroReleaseV1 = serde_json::from_slice(
                    &result
                        .outputs
                        .get(&PortId::from("output"))
                        .ok_or(F::ContentMismatch)?
                        .payload,
                )
                .map_err(|_| F::ContentMismatch)?;
                let destination = self.astro_destination(
                    &checked.scope.tenant_id,
                    &readback_context,
                    &request.scope,
                )?;
                if prepared.selection.scope != request.scope
                    || prepared.snapshot_hash != request.snapshot_hash
                    || prepared.preview_dispatch_key != request.dispatch_key
                    || prepared.origin != destination.origin
                {
                    return Err(F::IdentityMismatch.into());
                }
                let work =
                    super::astro_build_adapter::private_work(&self.root, &checked.execution_key)?;
                let tenant = checked.scope.tenant_id.clone();
                tokio::task::spawn_blocking(move || {
                    super::astro_build_adapter::verify_prepared_release(&work, &tenant, &prepared)
                })
                .await
                .map_err(|_| F::StorageUnavailable)??;
            }
        }
        Ok(decision)
    }

    #[cfg(target_os = "linux")]
    async fn confirmed_astro_candidate(
        &self,
        tenant: &str,
        context: &str,
        request: &seo_steps::publishing_operations::astro_snapshot::AstroCandidateReferenceV1,
    ) -> Result<
        seo_steps::publishing_operations::astro_snapshot::PrivateAstroCandidateV1,
        PublishingOwnerError,
    > {
        use seo_steps::publishing_operations::astro_snapshot::PrivateAstroCandidateV1;
        let payload = self
            .confirmed_astro_output(
                tenant,
                context,
                request,
                "publishing.preview.build",
                "publishing.preview.private_candidate",
            )
            .await?;
        let candidate: PrivateAstroCandidateV1 =
            serde_json::from_slice(&payload).map_err(|_| F::ContentMismatch)?;
        if candidate.selection.scope != request.scope
            || candidate.snapshot_hash != request.snapshot_hash
        {
            return Err(F::IdentityMismatch.into());
        }
        Ok(candidate)
    }

    #[cfg(target_os = "linux")]
    async fn confirmed_astro_output(
        &self,
        tenant: &str,
        context: &str,
        request: &seo_steps::publishing_operations::astro_snapshot::AstroCandidateReferenceV1,
        operation: &str,
        schema: &str,
    ) -> Result<Vec<u8>, PublishingOwnerError> {
        request.validate()?;
        if !request.scope.valid_for(tenant) || context != format!("site|{}", request.scope.site_key)
        {
            return Err(F::AuthorityMissing.into());
        }
        let run = Uuid::parse_str(&request.build_run_id).map_err(|_| F::InvalidInput)?;
        let bytes: Vec<u8> = sqlx::query_scalar(
            "SELECT r.result_bytes FROM pipeline.publishing_owner_attempts_v1 a
             JOIN pipeline.publishing_owner_results_v1 r
               ON r.run_id=a.run_id AND r.dispatch_key=a.dispatch_key
             WHERE a.run_id=$1 AND a.dispatch_key=$2
               AND a.authority->>'tenant_id'=$3 AND a.authority->>'context_key'=$4
               AND a.authority->>'operation_id'=$6
               AND a.authority->>'run_id'=$5 AND r.confirmed_by=a.started_by
               AND r.result_sha256=encode(public.digest(r.result_bytes,'sha256'),'hex')",
        )
        .bind(run)
        .bind(&request.dispatch_key)
        .bind(tenant)
        .bind(context)
        .bind(&request.build_run_id)
        .bind(operation)
        .fetch_optional(&self.runtime_pool)
        .await
        .map_err(sql_error)?
        .ok_or(F::AuthorityMissing)?;
        let result: OwnerResultV1 =
            serde_json::from_slice(&bytes).map_err(|_| F::ContentMismatch)?;
        let output = result
            .outputs
            .get(&PortId::from("output"))
            .ok_or(F::ContentMismatch)?;
        if result.dispatch_execution_key != request.dispatch_key
            || result.outputs.len() != 1
            || result.receipt_bytes.is_empty()
            || output.schema.id.as_str() != schema
            || output.schema.revision != 1
            || output.scope.tenant_id != tenant
            || output.scope.run_id != request.build_run_id
        {
            return Err(F::IdentityMismatch.into());
        }
        Ok(output.payload.clone())
    }

    #[cfg(target_os = "linux")]
    async fn preview(
        &self,
        tenant: &str,
        context: &str,
        request: &PreviewRequest,
        replay: Option<&PreviewReceipt>,
    ) -> Result<PreviewReceipt, PublishingOwnerError> {
        let reference = request.page.candidate_reference();
        let payload = self
            .confirmed_astro_output(
                tenant,
                context,
                &reference,
                "publishing.astro.build",
                "publishing.astro.manifest",
            )
            .await?;
        let receipt: BuildReceipt =
            serde_json::from_slice(&payload).map_err(|_| F::ContentMismatch)?;
        use seo_steps::publishing_operations::astro_snapshot::audit::PreviewPlan;
        let pin = &receipt.snapshot;
        let expires_at = pin.expires_at_utc_seconds;
        if pin.scope != request.page.scope
            || receipt.snapshot_hash != request.page.snapshot_hash
            || receipt.manifest_hash != request.manifest_hash
        {
            return Err(F::IdentityMismatch.into());
        }
        // Historical receipts predate A9. Do not attach new observations
        // when replaying them. New executions always require a bound plan.
        let plan = if replay.is_some_and(|stored| stored.audit.is_none()) {
            None
        } else {
            let (Json(pages), Json(identities)) = sqlx::query_as(
                "SELECT pages,identities FROM pipeline.astro_preview_plan_v1
                 WHERE snapshot_key=$1 AND tenant_id=$2 AND site_context=$3 AND receipt=$4",
            )
            .bind(&pin.snapshot_key)
            .bind(tenant)
            .bind(context)
            .bind(Json(pin))
            .fetch_optional(&self.runtime_pool)
            .await
            .map_err(sql_error)?
            .ok_or(F::StaleRelease)?;
            Some(PreviewPlan { pages, identities })
        };
        let work = super::astro_build_adapter::private_work(&self.root, &reference.dispatch_key)?;
        let tenant = tenant.to_owned();
        let page = request.clone();
        let (mut preview, browser) = tokio::task::spawn_blocking(move || {
            super::astro_build_adapter::read_pinned(&work, &tenant, &page, &receipt, plan.as_ref())
        })
        .await
        .map_err(|_| F::StorageUnavailable)??;
        if let Some(verified) = browser {
            let input = request.browser_request();
            // Reobserving a receipt verifies its physical source. It must not
            // launch another browser or replace the original measurement.
            preview.browser = Some(if let Some(stored) = replay {
                let proof = stored.browser.as_ref().ok_or(F::ReadbackMismatch)?;
                if proof.request != input
                    || proof.content_hash != preview.page.content_hash
                    || proof.url_path != preview.page.url_path
                    || proof.revision_id != preview.page.revision_id
                {
                    return Err(F::ReadbackMismatch.into());
                }
                proof.clone()
            } else {
                super::playwright_rs_adapter::observe_private(&input, verified).await?
            });
        }
        // The browser may have consumed the remainder of the lease.
        if std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| F::StorageUnavailable)?
            .as_secs()
            >= expires_at as u64
        {
            return Err(F::StaleRelease.into());
        }
        Ok(preview)
    }

    #[cfg(target_os = "linux")]
    async fn read_astro_page(
        &self,
        tenant: &str,
        context: &str,
        request: &seo_steps::publishing_operations::astro_snapshot::PrivateAstroPageReadV1,
    ) -> Result<
        seo_steps::publishing_operations::astro_snapshot::PrivateAstroPageV1,
        PublishingOwnerError,
    > {
        let candidate = self
            .confirmed_astro_candidate(tenant, context, &request.candidate_reference())
            .await?;
        let work = super::astro_build_adapter::private_work(&self.root, &request.dispatch_key)?;
        let tenant = tenant.to_owned();
        let request = request.clone();
        let page = tokio::task::spawn_blocking(move || {
            super::astro_build_adapter::read_private_page(&work, &tenant, &request, &candidate)
        })
        .await
        .map_err(|_| F::StorageUnavailable)??;
        Ok(page)
    }

    #[cfg(target_os = "linux")]
    async fn check_astro_release(
        &self,
        tenant: &str,
        context: &str,
        request: &seo_steps::publishing_operations::astro_snapshot::AstroReleaseCheckRequestV1,
    ) -> Result<
        seo_steps::publishing_operations::astro_snapshot::AstroReleaseAdmissionV1,
        PublishingOwnerError,
    > {
        use seo_steps::publishing_operations::astro_snapshot::PreparedAstroReleaseV1;
        request.validate()?;
        let destination = self.astro_destination(tenant, context, &request.prepared.scope)?;
        let payload = self
            .confirmed_astro_output(
                tenant,
                context,
                &request.prepared,
                "publishing.release.prepare",
                "publishing.release.prepared_astro",
            )
            .await?;
        let prepared: PreparedAstroReleaseV1 =
            serde_json::from_slice(&payload).map_err(|_| F::ContentMismatch)?;
        if prepared.selection.scope != request.prepared.scope
            || prepared.snapshot_hash != request.prepared.snapshot_hash
            || prepared.delivery_manifest_hash != request.delivery_manifest_hash
            || prepared.origin != destination.origin
        {
            return Err(F::IdentityMismatch.into());
        }
        let work =
            super::astro_build_adapter::private_work(&self.root, &request.prepared.dispatch_key)?;
        Ok(super::astro_build_adapter::check_prepared_release(
            &self.runtime_pool,
            &work,
            tenant,
            &prepared,
            request,
            &operation_protocol::owner_content_hash(&payload),
        )
        .await?)
    }

    #[cfg(target_os = "linux")]
    async fn admitted_astro_files(
        &self,
        tenant: &str,
        context: &str,
        admission: &seo_steps::publishing_operations::astro_snapshot::AstroReleaseAdmissionV1,
    ) -> Result<Vec<seo_ports::PublicReleaseFile>, PublishingOwnerError> {
        use seo_steps::publishing_operations::astro_snapshot::PreparedAstroReleaseV1;
        admission.validate()?;
        let destination =
            self.astro_destination(tenant, context, &admission.request.prepared.scope)?;
        if admission.origin != destination.origin {
            return Err(F::AuthorityMissing.into());
        }
        let payload = self
            .confirmed_astro_output(
                tenant,
                context,
                &admission.request.prepared,
                "publishing.release.prepare",
                "publishing.release.prepared_astro",
            )
            .await?;
        if operation_protocol::owner_content_hash(&payload) != admission.prepared_content_hash {
            return Err(F::ContentMismatch.into());
        }
        let prepared: PreparedAstroReleaseV1 =
            serde_json::from_slice(&payload).map_err(|_| F::ContentMismatch)?;
        if prepared.selection.scope != admission.request.prepared.scope
            || prepared.snapshot_hash != admission.request.prepared.snapshot_hash
            || prepared.delivery_manifest_hash != admission.request.delivery_manifest_hash
            || prepared.approval_hash != admission.approval_hash
            || prepared.origin != admission.origin
        {
            return Err(F::IdentityMismatch.into());
        }
        let work = super::astro_build_adapter::private_work(
            &self.root,
            &admission.request.prepared.dispatch_key,
        )?;
        let tenant_owned = tenant.to_owned();
        let files = tokio::task::spawn_blocking(move || {
            super::astro_build_adapter::verified_delivery_files(&work, &tenant_owned, &prepared)
        })
        .await
        .map_err(|_| F::StorageUnavailable)??;
        Ok(files)
    }

    #[cfg(target_os = "linux")]
    async fn deliver_astro_release(
        &self,
        tenant: &str,
        context: &str,
        run: Uuid,
        admission: &seo_steps::publishing_operations::astro_snapshot::AstroReleaseAdmissionV1,
        reconcile_only: bool,
    ) -> Result<
        seo_steps::publishing_operations::astro_snapshot::AstroDeliveryReceiptV1,
        PublishingOwnerError,
    > {
        let destination =
            self.astro_destination(tenant, context, &admission.request.prepared.scope)?;
        let delivery = NativeCloudflareStaticDelivery::new(&destination.origin);
        super::sqlx_seo_cms_adapter::deliver_admitted_astro_release(
            &self.runtime_pool,
            tenant,
            context,
            destination,
            &self.root,
            run,
            admission,
            self.admitted_astro_files(tenant, context, admission),
            &delivery,
            reconcile_only,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    async fn verify_astro_release(
        &self,
        tenant: &str,
        context: &str,
        run: Uuid,
        receipt: &seo_steps::publishing_operations::astro_snapshot::AstroDeliveryReceiptV1,
        reconcile_only: bool,
    ) -> Result<
        seo_steps::publishing_operations::astro_snapshot::AstroReleaseVerificationV1,
        PublishingOwnerError,
    > {
        receipt.validate()?;
        let destination =
            self.astro_destination(tenant, context, &receipt.admission.request.prepared.scope)?;
        if reconcile_only {
            // Recover an already committed result before touching private
            // build files or the mutable current public pointer. Only the
            // exact verification run can reuse its historical proof.
            let mut conn = self.runtime_pool.acquire().await.map_err(sql_error)?;
            if let Some(proof) = postgres_store::cms_evidence::read_committed_astro_verification(
                &mut conn,
                tenant,
                context,
                &destination.origin,
                &run.to_string(),
                receipt,
            )
            .await
            .map_err(sql_error)?
            {
                return Ok(proof);
            }
        }
        let delivery = NativeCloudflareStaticDelivery::new(&destination.origin);
        Ok(super::sqlx_seo_cms_adapter::verify_admitted_astro_release(
            &self.runtime_pool,
            tenant,
            context,
            destination,
            &self.root,
            run,
            receipt,
            &delivery,
        )
        .await?)
    }

    pub async fn execute(
        &self,
        run: Uuid,
        authority: &PublishingStartAuthorityV1,
        operation: &OperationRef,
        dispatch: &str,
        prepared: PreparedPublishingEffectV1,
        reconcile_only: bool,
    ) -> Result<PublishingEffectOutputV1, PublishingOwnerError> {
        if authority.run_id != run.to_string() || authority.operation_id != operation.id.as_str() {
            return Err(F::AuthorityMissing.into());
        }
        if reconcile_only
            && !matches!(
                &prepared,
                PreparedPublishingEffectV1::AstroReleaseDeliver(_)
                    | PreparedPublishingEffectV1::AstroReleaseVerify(_)
            )
        {
            return Err(F::AuthorityMissing.into());
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::PinnedBuild(pin) = &prepared {
            use super::astro_build_adapter::{build_pinned, private_work, InstalledAstroBuilder};
            let work = private_work(&self.root, dispatch)?;
            let builder = InstalledAstroBuilder::from_env()?;
            let receipt = build_pinned(
                &self.runtime_pool,
                &authority.tenant_id,
                pin,
                &work,
                &self.root,
                &builder,
            )
            .await?;
            return Ok(PublishingEffectOutputV1::PinnedBuild(Box::new(receipt)));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::PinnedPreview(request) = &prepared {
            let result = self
                .preview(&authority.tenant_id, &authority.context_key, request, None)
                .await?;
            return Ok(PublishingEffectOutputV1::PinnedPreview(Box::new(result)));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroPreview(request) = &prepared {
            use super::astro_build_adapter::{
                build_private_candidate, private_work, InstalledAstroBuilder,
            };
            let work = private_work(&self.root, dispatch)?;
            let builder = InstalledAstroBuilder::from_env()?;
            let candidate = build_private_candidate(
                &self.runtime_pool,
                &authority.tenant_id,
                &authority.context_key,
                request,
                &work,
                &self.root,
                &builder,
            )
            .await?;
            return Ok(PublishingEffectOutputV1::AstroPreview(Box::new(candidate)));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroPageRead(request) = &prepared {
            let page = self
                .read_astro_page(&authority.tenant_id, &authority.context_key, request)
                .await?;
            return Ok(PublishingEffectOutputV1::AstroPage(Box::new(page)));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroObserve(request) = &prepared {
            let candidate = self
                .confirmed_astro_candidate(
                    &authority.tenant_id,
                    &authority.context_key,
                    &request.page.candidate_reference(),
                )
                .await?;
            let work =
                super::astro_build_adapter::private_work(&self.root, &request.page.dispatch_key)?;
            let tenant = authority.tenant_id.clone();
            let page = request.page.clone();
            let verified = tokio::task::spawn_blocking(move || {
                super::astro_build_adapter::prepare_private_browser_page(
                    &work, &tenant, &page, &candidate,
                )
            })
            .await
            .map_err(|_| F::StorageUnavailable)??;
            let observation =
                super::playwright_rs_adapter::observe_private(request, verified).await?;
            return Ok(PublishingEffectOutputV1::AstroObservation(Box::new(
                observation,
            )));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroReleasePrepare(request) = &prepared {
            use super::astro_build_adapter::{prepare_release_candidate, InstalledAstroBuilder};
            let destination = self.astro_destination(
                &authority.tenant_id,
                &authority.context_key,
                &request.scope,
            )?;
            let candidate = self
                .confirmed_astro_candidate(&authority.tenant_id, &authority.context_key, request)
                .await?;
            let builder = InstalledAstroBuilder::from_env()?;
            let result = prepare_release_candidate(
                &self.runtime_pool,
                &authority.tenant_id,
                &request.dispatch_key,
                &candidate,
                &self.root,
                dispatch,
                &builder,
                &destination.origin,
            )
            .await?;
            return Ok(PublishingEffectOutputV1::AstroReleasePrepared(Box::new(
                result,
            )));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroReleaseCheck(request) = &prepared {
            let admission = self
                .check_astro_release(&authority.tenant_id, &authority.context_key, request)
                .await?;
            return Ok(PublishingEffectOutputV1::AstroReleaseAdmission(Box::new(
                admission,
            )));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroReleaseDeliver(admission) = &prepared {
            let receipt = self
                .deliver_astro_release(
                    &authority.tenant_id,
                    &authority.context_key,
                    run,
                    admission,
                    reconcile_only,
                )
                .await?;
            return Ok(PublishingEffectOutputV1::AstroDelivery(Box::new(receipt)));
        }
        #[cfg(target_os = "linux")]
        if let PreparedPublishingEffectV1::AstroReleaseVerify(receipt) = &prepared {
            let proof = self
                .verify_astro_release(
                    &authority.tenant_id,
                    &authority.context_key,
                    run,
                    receipt,
                    reconcile_only,
                )
                .await?;
            return Ok(PublishingEffectOutputV1::AstroVerification(Box::new(proof)));
        }
        let output = execute_native_publication_runtime(
            &authority.tenant_id,
            &authority.context_key,
            &self.root,
            prepared,
            authority.browser_egress.as_ref(),
        )
        .await?;
        Ok(output)
    }

    pub async fn confirm(
        &self,
        run: Uuid,
        execution_key: &str,
        permit: Uuid,
        result: &OwnerResultV1,
    ) -> Result<(), PublishingOwnerError> {
        let bytes = serde_json::to_vec(result).map_err(|_| F::ContentMismatch)?;
        let mut tx = self.authority_pool.begin().await.map_err(sql_error)?;
        let expected: String =
            sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                .bind(&bytes)
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
        let actual: String =
            sqlx::query_scalar("SELECT pipeline.confirm_publishing_owner_v1($1,$2,$3,$4)")
                .bind(run)
                .bind(execution_key)
                .bind(permit)
                .bind(bytes)
                .fetch_one(&mut *tx)
                .await
                .map_err(sql_error)?;
        if actual != expected {
            return Err(F::ContentMismatch.into());
        }
        tx.commit().await.map_err(sql_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_authority_database_response_is_not_an_authorization_refusal() {
        for kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::TimedOut,
        ] {
            let error = sqlx::Error::Io(std::io::Error::from(kind));
            assert!(matches!(
                sql_error(error),
                PublishingOwnerError::StoragePending
            ));
        }
        assert!(matches!(
            sql_error(sqlx::Error::PoolTimedOut),
            PublishingOwnerError::StoragePending
        ));
        for code in ["08003", "08006", "08007", "57P01", "57P02", "57P03"] {
            assert!(transient_storage_sqlstate(Some(code)));
        }
        for code in ["AV001", "AV003", "AV005", "42501", "28P01", "22023"] {
            assert!(!transient_storage_sqlstate(Some(code)));
        }
        assert!(!transient_storage_sqlstate(None));
        assert!(matches!(
            sql_error(sqlx::Error::RowNotFound),
            PublishingOwnerError::Failure(F::AuthorityMissing)
        ));
    }
}
