fn default_database_url() -> String {
    env::var("DATABASE_URL").unwrap_or_else(|_| {
        "postgres://postgres:postgres_password@localhost:5433/alegria".to_string()
    })
}

fn default_temporal_url() -> String {
    env::var("TEMPORAL_URL").unwrap_or_else(|_| "http://localhost:7233".to_string())
}

fn default_temporal_namespace() -> String {
    env::var("TEMPORAL_NAMESPACE").unwrap_or_else(|_| "default".to_string())
}

fn evaluate_gate_status(report: &Value, blocking_reasons: &mut Vec<String>) {
    let label = report
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("unknown_gate");
    let status = report
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("error");
    if status == "error" {
        let exit_code = report
            .get("exit_code")
            .and_then(Value::as_i64)
            .map(|code| code.to_string())
            .unwrap_or_else(|| "unknown".to_string());
        blocking_reasons.push(format!("{label} failed (exit_code={exit_code})"));
    }
}

async fn raw_reextract_empty(database_url: Option<String>, page_id: i64) -> Result<i32> {
    let pool = connect_pg(&database_url.unwrap_or_else(default_database_url)).await?;
    let restored = raw_crawl_adapter::recover_empty_raw_sections(&pool, page_id).await?;
    println!(
        "RAW_REEXTRACT_EMPTY page_id={page_id} recovered_sections={restored} status={}",
        if restored == 0 { "already_materialized" } else { "recovered" }
    );
    Ok(0)
}
