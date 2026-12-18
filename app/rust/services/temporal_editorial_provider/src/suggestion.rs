//! Single-use suggestion admission, provider I/O and charge reconciliation.
use super::*;
use editorial_core::operation_owner_schema_json::{
    suggestion_charge, suggestion_receipt, suggestion_result,
};
use editorial_core::suggestion::AuthorizedDraftBrief;

#[derive(sqlx::FromRow)]
struct SuggestionReservation {
    send_permit: Option<Uuid>,
    source_texts: Vec<String>,
    input_rate: i64,
    output_rate: i64,
    max_input_tokens: i64,
    response: Option<Vec<u8>>,
    result: Option<Vec<u8>>,
}

fn suggestion_error(error: sqlx::Error) -> ActivityError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("AV005") => terminal("editorial.suggestion.already_used"),
        Some("AV007") => terminal("editorial.suggestion.budget_exceeded"),
        Some("AV001" | "42501") => terminal("editorial.suggestion.denied"),
        _ => read_error(error),
    }
}

impl EditorialActivities {
    pub(super) async fn suggest(
        &self,
        invocation: &OwnerInvocationV1,
        parent: &[u8],
        child: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let invalid = || terminal("editorial.suggestion.invalid_request");
        let uncertain = || terminal("editorial.suggestion.outcome_unknown");
        let contract = SuggestDraft::contract();
        let source = admitted_input(invocation, &contract).map_err(|_| invalid())?;
        let input: AuthorizedDraftBrief =
            decode_suggestion(source, &checked.scope.tenant_id).map_err(|_| invalid())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| invalid())?;
        let body = suggestion_body(&input).map_err(|_| invalid())?;
        #[cfg(not(test))]
        let transport = SingleJsonPost::prepare_bearer(
            OPENAI_EDITORIAL_CHAT_ENDPOINT,
            &self.api_key,
            body.clone(),
            4_194_304,
            Duration::from_secs(90),
        )
        .map_err(|_| terminal("editorial.suggestion.transport_unavailable"))?;
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let reservation: SuggestionReservation = sqlx::query_as(
            "SELECT * FROM pipeline.begin_editorial_suggestion_v1($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(parent)
        .bind(source)
        .bind(checked.instance.as_str())
        .bind(child)
        .bind(&checked.execution_key)
        .bind(&body)
        .fetch_one(&mut *tx)
        .await
        .map_err(suggestion_error)?;
        let tariff = OpenAiEditorialTariffV1 {
            model: input.model.clone(),
            max_context_tokens: reservation.max_input_tokens as u64,
            input_usd_micros_per_million_tokens: reservation.input_rate as u64,
            output_usd_micros_per_million_tokens: reservation.output_rate as u64,
        };
        let quote = input
            .quote(&tariff, &body)
            .map_err(|_| terminal("editorial.suggestion.budget_exceeded"))?;
        if reservation.send_permit.is_some() {
            input
                .check_sources(&reservation.source_texts)
                .map_err(|_| terminal("editorial.suggestion.source_mismatch"))?;
        }
        // Never send until both the scope and the exact disclosed text are
        // checked and the independent single-use reservation is durable.
        tx.commit().await.map_err(read_error)?;
        let (raw, permit, saved) = match (
            reservation.send_permit,
            reservation.response,
            reservation.result,
        ) {
            (Some(permit), None, None) => {
                #[cfg(not(test))]
                let raw = transport.execute().await.map_err(|_| uncertain())?;
                #[cfg(test)]
                let raw = std::fs::read(
                    std::env::var("EDITORIAL_TEST_RESPONSE").map_err(|_| uncertain())?,
                )
                .map_err(|_| uncertain())?;
                (raw, Some(permit), None)
            }
            (None, Some(_), None) => {
                return Err(terminal("editorial.suggestion.invalid_response_or_usage"))
            }
            (None, Some(response), Some(result)) => (response, None, Some(result)),
            _ => return Err(uncertain()),
        };
        let proposal = suggestion_result(&input, &quote, &raw);
        // Persist verified usage even if the answer is refused or unfit for the CMS.
        if let Some(permit) = permit {
            let (usage, cost) = suggestion_charge(&raw, &quote).map_err(|_| uncertain())?;
            sqlx::query("SELECT pipeline.confirm_editorial_suggestion_v1($1,$2,$3,$4,$5,$6,$7)")
                .bind(permit)
                .bind(&checked.execution_key)
                .bind(&raw)
                .bind(proposal.as_ref().ok().map(|(bytes, _)| bytes))
                .bind(usage.billable_input_tokens as i64)
                .bind(usage.billable_output_tokens as i32)
                .bind(cost as i64)
                .execute(&self.pool)
                .await
                .map_err(|_| uncertain())?;
        }
        let (bytes, doc) =
            proposal.map_err(|_| terminal("editorial.suggestion.invalid_response_or_usage"))?;
        if saved.is_some_and(|s| s != bytes) {
            return Err(terminal("editorial.suggestion.receipt_conflict"));
        }
        let sha = self.result_sha(&bytes).await?;
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: contract.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("editorial.provider.suggest:{}", input.authorization_id),
                    payload: bytes.clone(),
                },
            )]),
            receipt_bytes: suggestion_receipt(&doc, &checked.execution_key, &sha, &raw)
                .map_err(|_| uncertain())?,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "editorial suggestion")
            .map_err(|_| terminal("editorial.suggestion.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal("editorial.suggestion.receipt_conflict"))?;
        Ok(result)
    }
}
