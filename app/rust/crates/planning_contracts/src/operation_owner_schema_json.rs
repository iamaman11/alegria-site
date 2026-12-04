//! Strict, shared JSON wire boundary for the independently admitted plan.
use operation_protocol::{DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES};

use crate::{SiteChangesV1, SitePlanCommitFailureV1, SitePlanReceiptV1};

/// Strict typed wire ingress for the independent PG writer.
pub fn decode_site_plan_changes(bytes: &[u8]) -> Result<SiteChangesV1, SitePlanCommitFailureV1> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(SitePlanCommitFailureV1::InvalidChanges);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| SitePlanCommitFailureV1::InvalidChanges)?;
    serde_json::from_value(value).map_err(|_| SitePlanCommitFailureV1::InvalidChanges)
}

/// Encode a completed SQL receipt without changing its canonical identity.
pub fn encode_site_plan_receipt(
    receipt: &SitePlanReceiptV1,
) -> Result<Vec<u8>, SitePlanCommitFailureV1> {
    let bytes = serde_json::to_vec(receipt)
        .map_err(|_| SitePlanCommitFailureV1::PersistenceUnavailable)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(SitePlanCommitFailureV1::PersistenceUnavailable);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_object_and_duplicate_members() {
        for bytes in [
            b"null".as_slice(),
            b"[]".as_slice(),
            br#"{"source":{},"source":{}}"#.as_slice(),
        ] {
            assert_eq!(
                decode_site_plan_changes(bytes).unwrap_err(),
                SitePlanCommitFailureV1::InvalidChanges
            );
        }
    }
}
