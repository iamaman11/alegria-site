use anyhow::{anyhow, Result};
use http_client::{ProviderCredential, ProviderMethod, SingleProviderRequest};
use serde_json::json;
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let token =
        std::env::var("GSC_ACCESS_TOKEN").map_err(|_| anyhow!("GSC_ACCESS_TOKEN is not set"))?;
    let site_url = std::env::var("GSC_SITE_URL").map_err(|_| anyhow!("GSC_SITE_URL is not set"))?;

    // Legacy operator connectivity check only. No raw provider data in logs,
    // no mutation or operation dispatch through this command.
    let response = SingleProviderRequest::prepare(
        ProviderMethod::Get,
        "https://www.googleapis.com/webmasters/v3/sites",
        ProviderCredential::Bearer(&token),
        None,
        512 * 1024,
        Duration::from_secs(30),
    )?
    .execute()
    .await?;
    let status = response.status;
    println!(
        "{}",
        json!({
            "status": if (200..300).contains(&status) { "ok" } else { "error" },
            "http_status": status,
            "site_url": site_url,
        })
    );
    Ok(())
}
