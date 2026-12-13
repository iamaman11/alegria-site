//! Shared startup validation for function-only PostgreSQL owner credentials.
use std::path::Path;

use anyhow::{ensure, Result};
use postgres_store::truth_review_effect_v3::assert_unprivileged_pg_effect_role;
use sqlx::PgPool;

pub(crate) async fn connect_exact_role(
    effect_pool: &PgPool,
    env: &str,
    function: &str,
) -> Result<Option<PgPool>> {
    connect_role_group(effect_pool, env, &[function]).await
}

/// Validate the exact function set for one coherent owner authority.
/// No table access, role switching or unrelated SECURITY DEFINER functions.
pub(crate) async fn connect_role_group(
    effect_pool: &PgPool,
    env: &str,
    functions: &[&str],
) -> Result<Option<PgPool>> {
    ensure!(!functions.is_empty(), "Empty PostgreSQL capability group");
    let Some(path) = std::env::var_os(env) else {
        return Ok(None);
    };
    let bytes = super::operator_dag_governance::read_private_operator_file(
        Path::new(&path),
        "Function-only PostgreSQL DSN",
    )?;
    let url = String::from_utf8(bytes)?;
    let url = url.trim_end_matches(['\r', '\n']);
    ensure!(
        !url.is_empty() && url.trim() == url && !url.contains(['\r', '\n']),
        "Function-only PostgreSQL DSN malformed"
    );
    let pool = PgPool::connect(url)
        .await
        .map_err(|_| anyhow::anyhow!("Function-only PostgreSQL database unavailable"))?;
    assert_unprivileged_pg_effect_role(&pool).await?;
    let login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(&pool)
        .await?;
    let effect_login: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(effect_pool)
        .await?;
    ensure!(
        login != effect_login,
        "Function-only PostgreSQL owner requires separate LOGIN"
    );
    let rights: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM unnest($1::text[]) AS f(signature)
             WHERE to_regprocedure(f.signature) IS NULL
                OR NOT has_function_privilege(current_user,to_regprocedure(f.signature),'EXECUTE'))
         AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND c.relkind IN ('r','p','v','m','f')
               AND (has_any_column_privilege(current_user,c.oid,'SELECT')
                 OR has_any_column_privilege(current_user,c.oid,'INSERT')
                 OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                 OR has_table_privilege(current_user,c.oid,'DELETE')
                 OR has_table_privilege(current_user,c.oid,'TRUNCATE')))
         AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND p.prosecdef AND has_function_privilege(current_user,p.oid,'EXECUTE')
               AND p.oid <> 'pipeline.current_session_tenant_v1()'::regprocedure
               AND NOT EXISTS (SELECT 1 FROM unnest($1::text[]) AS f(signature)
                               WHERE p.oid=to_regprocedure(f.signature)))",
    )
    .bind(
        functions
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>(),
    )
    .fetch_one(&pool)
    .await?;
    if !rights {
        let missing: Vec<String> = sqlx::query_scalar(
            "SELECT signature FROM unnest($1::text[]) AS f(signature)
             WHERE to_regprocedure(signature) IS NULL
                OR NOT has_function_privilege(current_user,to_regprocedure(signature),'EXECUTE')
             ORDER BY signature",
        )
        .bind(
            functions
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .fetch_all(&pool)
        .await?;
        let unexpected_functions: Vec<String> = sqlx::query_scalar(
            "SELECT p.oid::regprocedure::text FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND p.prosecdef AND has_function_privilege(current_user,p.oid,'EXECUTE')
               AND p.oid <> 'pipeline.current_session_tenant_v1()'::regprocedure
               AND NOT EXISTS (SELECT 1 FROM unnest($1::text[]) AS f(signature)
                               WHERE p.oid=to_regprocedure(f.signature))
             ORDER BY p.oid::regprocedure::text",
        )
        .bind(
            functions
                .iter()
                .map(|value| (*value).to_owned())
                .collect::<Vec<_>>(),
        )
        .fetch_all(&pool)
        .await?;
        let unexpected_relations: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I.%I',n.nspname,c.relname) FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND c.relkind IN ('r','p','v','m','f')
               AND (has_any_column_privilege(current_user,c.oid,'SELECT')
                 OR has_any_column_privilege(current_user,c.oid,'INSERT')
                 OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                 OR has_table_privilege(current_user,c.oid,'DELETE')
                 OR has_table_privilege(current_user,c.oid,'TRUNCATE'))
             ORDER BY n.nspname,c.relname",
        )
        .fetch_all(&pool)
        .await?;
        anyhow::bail!(
            "PostgreSQL owner requires exact function-only capability: {env}; missing={missing:?}; unexpected_functions={unexpected_functions:?}; unexpected_relations={unexpected_relations:?}"
        );
    }
    Ok(Some(pool))
}
