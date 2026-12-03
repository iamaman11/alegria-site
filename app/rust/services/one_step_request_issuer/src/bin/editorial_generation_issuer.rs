//! Separately credentialed ED-02 admission command in the existing issuer
//! package. No Temporal client, provider transport or business-root writer.
#[path = "../private_file.rs"]
mod private_file;

use std::{env, path::Path};

use anyhow::{ensure, Context, Result};
use editorial_core::admission::prepare_editorial_admission;
use editorial_core::operation_owner_schema_json::{
    decode_editorial_evidence_observation, decode_editorial_generation_request,
    decode_openai_editorial_tariff,
};
use operation_protocol::RunScope;
use sqlx::PgPool;
use uuid::Uuid;

const ENABLE: &str = "ALEGRIA_ENABLE_EDITORIAL_GENERATION_ISSUER_V1";
const DSN: &str = "EDITORIAL_GENERATION_ISSUER_DATABASE_URL_FILE";
const TARIFF: &str = "EDITORIAL_GENERATION_ISSUER_TARIFF_FILE";

#[derive(sqlx::FromRow)]
struct SealedIssuance {
    run_id: Uuid,
    tenant_id: String,
    context_key: String,
    instance_id: String,
    artifact_id: String,
    source_hash: String,
    command_hash: String,
}

fn private_configuration(variable: &str) -> Result<Vec<u8>> {
    let path = env::var_os(variable).context("private configuration missing")?;
    private_file::read_private_file(Path::new(&path))
}

async fn issue(grant: Uuid, path: &Path) -> Result<()> {
    ensure!(
        env::var(ENABLE).as_deref() == Ok("true"),
        "issuer not explicitly enabled"
    );
    let source = private_file::read_private_file(path).context("editorial_issuer_source")?;
    let tariff = decode_openai_editorial_tariff(&private_configuration(TARIFF)?)
        .context("editorial_issuer_tariff")?;
    let dsn = String::from_utf8(private_configuration(DSN)?).context("editorial_issuer_dsn")?;
    let dsn = dsn.trim_end_matches(['\r', '\n']);
    ensure!(!dsn.is_empty() && dsn.trim() == dsn, "issuer DSN invalid");
    let pool = PgPool::connect(dsn)
        .await
        .context("editorial_issuer_connect")?;
    let mut tx = pool.begin().await.context("editorial_issuer_transaction")?;
    let sealed: SealedIssuance =
        sqlx::query_as("SELECT * FROM pipeline.read_editorial_generation_issuance_v1($1)")
            .bind(grant)
            .fetch_one(&mut *tx)
            .await
            .context("editorial_issuer_sealed_grant")?;
    ensure!(
        !sealed.instance_id.is_empty() && !sealed.artifact_id.is_empty(),
        "sealed identities absent"
    );
    let scope = RunScope {
        tenant_id: sealed.tenant_id.clone(),
        run_id: sealed.run_id.to_string(),
    };
    let decoded = decode_editorial_generation_request(&source, &scope)
        .context("editorial_issuer_typed_request")?;
    let brief = &decoded.assembly.brief;
    let observed: String =
        sqlx::query_scalar("SELECT pipeline.observe_editorial_evidence_v1($1,$2,$3,$4)::text")
            .bind(&scope.tenant_id)
            .bind(&sealed.context_key)
            .bind(&brief.page_node_key)
            .bind(&brief.target_audience)
            .fetch_one(&mut *tx)
            .await
            .context("editorial_issuer_evidence_read")?;
    let evidence = decode_editorial_evidence_observation(observed.as_bytes())
        .context("editorial_issuer_evidence_decode")?;
    let prepared = prepare_editorial_admission(
        &source,
        b"{}",
        &scope,
        &sealed.context_key,
        &sealed.source_hash,
        &sealed.command_hash,
        &evidence,
        &tariff,
    )
    .context("editorial_issuer_exact_admission")?;
    let quote = prepared.request.quote();
    let issued: Uuid = sqlx::query_scalar(
        "SELECT pipeline.issue_editorial_generation_admission_v1(
         $1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9,$10,$11,$12,$13)",
    )
    .bind(grant)
    .bind(&source)
    .bind(prepared.request.body())
    .bind(&quote.prompt_hash)
    .bind(&prepared.source_hash)
    .bind(&prepared.command_hash)
    .bind(&observed)
    .bind(&quote.model)
    .bind(i64::try_from(quote.max_billable_input_tokens)?)
    .bind(i32::try_from(quote.max_billable_output_tokens)?)
    .bind(i64::try_from(quote.input_usd_micros_per_million_tokens)?)
    .bind(i64::try_from(quote.output_usd_micros_per_million_tokens)?)
    .bind(i64::try_from(prepared.request.maximum_cost())?)
    .fetch_one(&mut *tx)
    .await
    .context("editorial_issuer_insert")?;
    ensure!(issued == grant, "issuer returned different grant");
    tx.commit()
        .await
        .context("editorial_issuer_commit_unknown")?;
    println!("EDITORIAL_GENERATION_ADMISSION_ISSUED_NOT_STARTED grant_id={grant}");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    let grant = args.next();
    let source = args.next();
    ensure!(command.as_deref()==Some(std::ffi::OsStr::new("--issue-editorial-v1"))
        && grant.is_some() && source.is_some() && args.next().is_none(),
        "usage: editorial_generation_issuer --issue-editorial-v1 GRANT_UUID /absolute/private/request.json");
    let grant = grant.unwrap();
    let grant_text = grant.to_str().context("grant UUID invalid")?;
    let id = Uuid::parse_str(grant_text)?;
    ensure!(
        !id.is_nil() && id.to_string() == grant_text,
        "grant UUID must be canonical"
    );
    match issue(id, Path::new(&source.unwrap())).await {
        Ok(()) => Ok(()),
        Err(error) => {
            const STAGES: &[&str] = &[
                "editorial_issuer_source",
                "editorial_issuer_tariff",
                "editorial_issuer_dsn",
                "editorial_issuer_connect",
                "editorial_issuer_transaction",
                "editorial_issuer_sealed_grant",
                "editorial_issuer_typed_request",
                "editorial_issuer_evidence_read",
                "editorial_issuer_evidence_decode",
                "editorial_issuer_exact_admission",
                "editorial_issuer_insert",
                "editorial_issuer_commit_unknown",
            ];
            let stage = STAGES
                .iter()
                .copied()
                .find(|stage| error.chain().any(|e| e.to_string() == *stage))
                .unwrap_or("editorial_issuer_configuration");
            eprintln!("{stage}: sensitive diagnostic withheld; no Start requested");
            anyhow::bail!("editorial admission refused or commit unconfirmed; inspect exact grant before retry");
        }
    }
}
