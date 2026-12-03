pub use seo_steps::operation_owner_schema_json::editorial_allowed_support;
use seo_steps::operation_owner_schema_json::prompt_from_input;

fn basic_json_headers() -> Result<reqwest::header::HeaderMap, DomainError> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        "application/json"
            .parse()
            .map_err(|e| DomainError::InfraUnavailable {
                message: format!("invalid content-type header: {e}"),
            })?,
    );
    Ok(headers)
}

fn openai_headers(api_key: &str) -> Result<reqwest::header::HeaderMap, DomainError> {
    let mut headers = basic_json_headers()?;
    headers.insert(
        AUTHORIZATION,
        format!("Bearer {api_key}")
            .parse()
            .map_err(|e| DomainError::InfraUnavailable {
                message: format!("invalid OpenAI auth header: {e}"),
            })?,
    );
    Ok(headers)
}

fn anthropic_headers(api_key: &str) -> Result<reqwest::header::HeaderMap, DomainError> {
    let mut headers = basic_json_headers()?;
    headers.insert(
        "x-api-key",
        api_key.parse().map_err(|e| DomainError::InfraUnavailable {
            message: format!("invalid Anthropic api key header: {e}"),
        })?,
    );
    headers.insert(
        "anthropic-version",
        "2023-06-01"
            .parse()
            .map_err(|e| DomainError::InfraUnavailable {
                message: format!("invalid Anthropic version header: {e}"),
            })?,
    );
    Ok(headers)
}

fn request_timeout() -> Duration {
    Duration::from_secs(
        std::env::var("SEO_LLM_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(DEFAULT_TIMEOUT_SECS),
    )
}

fn allow_fallback_on_error() -> bool {
    std::env::var("SEO_LLM_ALLOW_DETERMINISTIC_FALLBACK_ON_ERROR")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

async fn post_json_with_retries(
    url: &str,
    headers: reqwest::header::HeaderMap,
    body: &Value,
    timeout: Duration,
    max_retries: usize,
) -> Result<Value, DomainError> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| DomainError::InfraUnavailable {
            message: format!("llm http client build failed: {e}"),
        })?;
    let mut last_error = String::new();
    for attempt in 0..=max_retries {
        let response = client
            .post(url)
            .headers(headers.clone())
            .json(body)
            .send()
            .await;
        match response {
            Ok(response) => {
                let status = response.status();
                let text = response
                    .text()
                    .await
                    .map_err(|e| DomainError::InfraUnavailable {
                        message: format!("llm http read failed: {e}"),
                    })?;
                if !status.is_success() {
                    last_error = format!("status={} body={}", status, text);
                } else {
                    return serde_json::from_str::<Value>(&text).map_err(|e| {
                        DomainError::InfraUnavailable {
                            message: format!("llm response JSON decode failed: {e}; body={text}"),
                        }
                    });
                }
            }
            Err(error) => {
                last_error = format!("request error from {url}: {error:?}");
            }
        }
        if attempt < max_retries {
            tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
        }
    }
    Err(DomainError::InfraUnavailable {
        message: format!("llm request failed after retries: {last_error}"),
    })
}
