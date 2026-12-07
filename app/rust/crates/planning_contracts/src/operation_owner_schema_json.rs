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
    let bytes =
        serde_json::to_vec(receipt).map_err(|_| SitePlanCommitFailureV1::PersistenceUnavailable)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(SitePlanCommitFailureV1::PersistenceUnavailable);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_scope_has_one_canonical_identity_and_disjoint_wire_shape() {
        let value = serde_json::json!({
            "market": "Furniture",
            "locale": "en-GB",
            "site_key": "furniture-shop",
            "topic_key": "warranty"
        });
        let scope: crate::PlanningScopeV1 = serde_json::from_value(value.clone()).unwrap();
        let normalized = scope.normalized().unwrap();
        assert_eq!(normalized.signature().unwrap(), scope.signature().unwrap());
        assert_eq!(normalized.normalized().unwrap(), normalized);
        assert!(scope.visa_payload().is_err());
        let mut mixed = value.clone();
        mixed["visa_type"] = serde_json::json!("tourist");
        assert!(serde_json::from_value::<crate::PlanningScopeV1>(mixed).is_err());
        let mut forged = value;
        forged["scope_signature"] = serde_json::json!("forged");
        let forged: crate::PlanningScopeV1 = serde_json::from_value(forged).unwrap();
        assert!(forged.signature().is_err());
    }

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
