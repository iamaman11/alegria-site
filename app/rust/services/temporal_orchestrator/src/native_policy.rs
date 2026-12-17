//! Function-only policy connection for the native command client.
//! The default worker has no SQL dependency. The authenticated installation
//! supplies context, subject and credentials, never the command payload.

use operation_protocol::OperationDagRunV6;

use crate::pure_application::PureApplicationError;

#[derive(Clone)]
pub(super) struct NativePolicy {
    #[cfg(feature = "native-policy")]
    pool: sqlx::PgPool,
    #[cfg(feature = "native-policy")]
    context: String,
    #[cfg(feature = "native-policy")]
    principal: String,
    pub(super) work: Option<String>,
}

impl NativePolicy {
    pub(super) fn load() -> Result<Option<Self>, PureApplicationError> {
        let Some(path) = std::env::var_os("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE") else {
            return Ok(None);
        };
        #[cfg(not(feature = "native-policy"))]
        {
            let _ = path;
            Err(PureApplicationError::PolicyUnavailable)
        }
        #[cfg(feature = "native-policy")]
        {
            use std::{path::Path, time::Duration};

            let unavailable = |_| PureApplicationError::PolicyUnavailable;
            let path = Path::new(&path);
            let meta = std::fs::symlink_metadata(path).map_err(unavailable)?;
            if !path.is_absolute() || !meta.is_file() || meta.len() > 4096 {
                return Err(PureApplicationError::PolicyUnavailable);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(PureApplicationError::PolicyUnavailable);
                }
            }
            let secret = std::fs::read_to_string(path).map_err(unavailable)?;
            let secret = secret.trim_end_matches(['\r', '\n']);
            if secret.is_empty() || secret.trim() != secret || secret.contains(['\r', '\n']) {
                return Err(PureApplicationError::PolicyUnavailable);
            }
            let context = std::env::var("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT")
                .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            let principal = std::env::var("SITE_ARCHITECT_NATIVE_MCP_SUBJECT")
                .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            if context.is_empty()
                || context.len() > 512
                || context.trim() != context
                || principal.is_empty()
                || principal.len() > 256
                || !principal
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
            {
                return Err(PureApplicationError::PolicyUnavailable);
            }
            let pool = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .acquire_timeout(Duration::from_secs(5))
                .connect_lazy(secret)
                .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            Ok(Some(Self {
                pool,
                context,
                principal,
                work: None,
            }))
        }
    }

    pub(super) fn schedule_identity(&self) -> Result<(&str, &str), PureApplicationError> {
        #[cfg(feature = "native-policy")]
        {
            Ok((&self.context, &self.principal))
        }
        #[cfg(not(feature = "native-policy"))]
        {
            Err(PureApplicationError::PolicyUnavailable)
        }
    }

    pub(super) async fn authorize(
        &self,
        run: &OperationDagRunV6,
    ) -> Result<(), PureApplicationError> {
        #[cfg(not(feature = "native-policy"))]
        {
            let _ = run;
            Err(PureApplicationError::PolicyUnavailable)
        }
        #[cfg(feature = "native-policy")]
        {
            let run_id = uuid::Uuid::parse_str(&run.plan.scope.run_id)
                .map_err(|_| PureApplicationError::InvalidRequestId)?;
            let bytes = serde_json::to_vec(run).map_err(|_| PureApplicationError::PolicyDenied)?;
            // The descriptive label and the immutable authorization share one
            // transaction. Never leave session-local state on a pooled connection.
            let mut tx = self
                .pool
                .begin()
                .await
                .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            sqlx::query("SELECT set_config('site_architect.work',$1,true)")
                .bind(self.work.as_deref().unwrap_or(""))
                .execute(&mut *tx)
                .await
                .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            let admitted: bool = sqlx::query_scalar(
                "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)",
            )
            .bind(run_id)
            .bind(&self.context)
            .bind(&self.principal)
            .bind(bytes)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| {
                if matches!(
                    error
                        .as_database_error()
                        .and_then(|db| db.code())
                        .as_deref(),
                    Some("AV001" | "42501")
                ) {
                    PureApplicationError::PolicyDenied
                } else {
                    PureApplicationError::PolicyOutcomeUnknown
                }
            })?;
            tx.commit()
                .await
                .map_err(|_| PureApplicationError::PolicyOutcomeUnknown)?;
            if !admitted {
                return Err(PureApplicationError::PolicyAlreadyRecorded);
            }
            Ok(())
        }
    }

    pub(super) async fn verify_start(
        &self,
        request_id: &str,
        bytes: &[u8],
    ) -> Result<(), PureApplicationError> {
        #[cfg(not(feature = "native-policy"))]
        {
            let _ = (request_id, bytes);
            Err(PureApplicationError::PolicyUnavailable)
        }
        #[cfg(feature = "native-policy")]
        {
            let run_id = uuid::Uuid::parse_str(request_id)
                .map_err(|_| PureApplicationError::InvalidRequestId)?;
            let verified: bool = sqlx::query_scalar(
                "SELECT pipeline.verify_site_architect_local_start_v1($1,$2,$3,$4)",
            )
            .bind(run_id)
            .bind(&self.context)
            .bind(&self.principal)
            .bind(bytes)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| PureApplicationError::PolicyUnavailable)?;
            if !verified {
                return Err(PureApplicationError::PolicyDenied);
            }
            Ok(())
        }
    }
}

#[cfg(feature = "native-policy")]
mod paid_archive;
#[cfg(feature = "native-policy")]
pub(super) use paid_archive::{ArchiveReadRequest, VerifiedArchivePage};
