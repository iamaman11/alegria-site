//! Reviewed JSON reply adapter. No credential, SQL diagnostic, private path,
//! bearer token or unverified caller string may appear in a public receipt.

use serde::Serialize;
use uuid::Uuid;

#[derive(Serialize)]
struct Approved<'a> {
    schema_revision: u16,
    operation: &'static str,
    status: &'static str,
    request_id: Uuid,
    authorization_event_id: Uuid,
    plan_hash: &'a str,
    execution: &'static str,
}

#[derive(Serialize)]
struct Refused {
    schema_revision: u16,
    operation: &'static str,
    status: &'static str,
    execution: &'static str,
}

pub(crate) fn approved(request_id: Uuid, authorization_event_id: Uuid, plan_hash: &str) -> String {
    serde_json::to_string(&Approved {
        schema_revision: 1,
        operation: "approve_inline_pure_one_step_v1",
        status: "approved_not_granted",
        request_id,
        authorization_event_id,
        plan_hash,
        execution: "not_started",
    })
    .expect("fixed approval report serialization")
}

pub(crate) fn refused() -> String {
    serde_json::to_string(&Refused {
        schema_revision: 1,
        operation: "approve_inline_pure_one_step_v1",
        status: "approval_refused",
        execution: "not_started",
    })
    .expect("fixed refusal report serialization")
}

pub(crate) fn outcome_unknown() -> String {
    serde_json::to_string(&Refused {
        schema_revision: 1,
        operation: "approve_inline_pure_one_step_v1",
        status: "approval_outcome_unknown",
        execution: "not_started",
    })
    .expect("fixed uncertain report serialization")
}
