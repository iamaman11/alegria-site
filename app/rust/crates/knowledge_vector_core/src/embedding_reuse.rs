//! Internal reuse planning for one admitted embedding request.
//! Only the owner may supply independently confirmed references. A plan
//! identifies candidates, not authority to trust bytes or send to Voyage.
use anyhow::Result as AnyResult;
use truth_domain::vector_embedding_contract::{
    EmbeddedItemV1, EmbeddingCorpusV1, EmbeddingFailureV1, EmbeddingIdentityV1,
    EmbeddingModeV1, EmbeddingPointAddressV1, EmbeddingReferenceV1, EmbeddingRequestV1,
    EmbeddingSetV1,
};

/// Address into an existing immutable result. The owner must resolve and
/// verify the original receipt and result digest before using coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusedPoint {
    pub reference: EmbeddingReferenceV1,
    pub ordinal: usize,
}

/// Slots retain the original input order. Missing contextual documents are
/// passed intact, never reconstructed from isolated chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReusePlan {
    pub slots: Vec<Option<ReusedPoint>>,
    pub missing_request: Option<EmbeddingRequestV1>,
}

fn equivalent_input(left: &EmbeddingIdentityV1, right: &EmbeddingIdentityV1) -> bool {
    left.text_hash == right.text_hash
        && match (&left.context, &right.context) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                left.document_hash == right.document_hash && left.chunk_order == right.chunk_order
            }
            _ => false,
        }
}

/// Match computational input, not business identity. The caller must retain
/// the NEW request's item keys and source lineage when producing its result.
/// Foreign scopes/profiles are excluded even when the text matches.
pub fn plan_reuse(
    request: &EmbeddingRequestV1,
    confirmed: &[EmbeddingReferenceV1],
    tenant: &str,
) -> Result<ReusePlan, EmbeddingFailureV1> {
    let identities = request.identities(tenant)?;
    let mut candidates = Vec::new();
    for reference in confirmed {
        if reference.scope != request.scope || reference.profile != request.profile {
            continue;
        }
        reference.validate(tenant)?;
        candidates.push(reference);
    }
    candidates.sort_by(|left, right| {
        left.origin
            .cmp(&right.origin)
            .then_with(|| left.result_sha256.cmp(&right.result_sha256))
    });

    let mut slots = vec![None; identities.len()];
    let mut offset = 0;
    let mut reuse_unit = |count: usize| {
        let start = offset;
        offset += count;
        let wanted = &identities[start..offset];
        for reference in &candidates {
            // A whole contextual unit must exist in the same prior result.
            // Matching ordered contiguous identities prevents mixing documents.
            let first = reference.items.windows(count).position(|window| {
                wanted
                    .iter()
                    .zip(window)
                    .all(|(left, right)| equivalent_input(left, right))
            });
            if let Some(first) = first {
                for (index, slot) in slots[start..offset].iter_mut().enumerate() {
                    *slot = Some(ReusedPoint {
                        reference: (**reference).clone(),
                        ordinal: first + index,
                    });
                }
                return true;
            }
        }
        false
    };
    let missing = match &request.corpus {
        EmbeddingCorpusV1::Text { items } => {
            let items = items
                .iter()
                .filter(|_| !reuse_unit(1))
                .cloned()
                .collect::<Vec<_>>();
            (!items.is_empty()).then_some(EmbeddingCorpusV1::Text { items })
        }
        EmbeddingCorpusV1::Contextual { documents } => {
            let documents = documents
                .iter()
                .filter(|document| !reuse_unit(document.chunks.len()))
                .cloned()
                .collect::<Vec<_>>();
            (!documents.is_empty()).then_some(EmbeddingCorpusV1::Contextual { documents })
        }
    };
    let missing_request = missing.map(|corpus| EmbeddingRequestV1 {
        scope: request.scope.clone(),
        profile: request.profile,
        corpus,
    });
    if let Some(missing) = &missing_request {
        missing.identities(tenant)?;
    }
    Ok(ReusePlan {
        slots,
        missing_request,
    })
}

/// Resolve only the confirmed result locators actually selected by the plan.
/// The caller obtains these locators from its admitted SQL receipt lookup.
/// Never turn a missing or corrupted selected result into a provider cache miss.
pub async fn resolve_reuse(
    client: &vector_qdrant::Qdrant,
    request: &EmbeddingRequestV1,
    confirmed: &[EmbeddingReferenceV1],
    tenant: &str,
) -> AnyResult<(ReusePlan, Vec<(EmbeddingReferenceV1, EmbeddingSetV1)>)> {
    let plan = plan_reuse(request, confirmed, tenant)?;
    let mut resolved = Vec::new();
    for point in plan.slots.iter().flatten() {
        if resolved
            .iter()
            .any(|(reference, _)| reference == &point.reference)
        {
            continue;
        }
        let result =
            crate::embedding_storage::read_embedding_reference(client, &point.reference, tenant)
                .await?;
        resolved.push((point.reference.clone(), result));
    }
    Ok((plan, resolved))
}

/// Choose the existing physical address when the searchable source identity
/// is unchanged. For new source lineage, use a distinct point so a search
/// can retrieve the correct saved section, without re-paying the provider.
pub fn result_addresses(
    request: &EmbeddingRequestV1,
    plan: &ReusePlan,
    origin: &str,
    tenant: &str,
) -> Result<Vec<EmbeddingPointAddressV1>, EmbeddingFailureV1> {
    let identities = request.identities(tenant)?;
    if identities.len() != plan.slots.len() {
        return Err(EmbeddingFailureV1::ReceiptInvalid);
    }
    identities
        .iter()
        .zip(&plan.slots)
        .enumerate()
        .map(|(ordinal, (identity, slot))| {
            if let Some(point) = slot {
                let prior = point
                    .reference
                    .items
                    .get(point.ordinal)
                    .ok_or(EmbeddingFailureV1::ReceiptInvalid)?;
                if point.reference.scope != request.scope
                    || point.reference.profile != request.profile
                    || !equivalent_input(identity, prior)
                {
                    return Err(EmbeddingFailureV1::ReceiptInvalid);
                }
                let same_projection = request.profile.mode != EmbeddingModeV1::Document
                    || (identity.source == prior.source
                        && (identity.source.is_none() || identity.context == prior.context));
                if same_projection {
                    return point
                        .reference
                        .points
                        .get(point.ordinal)
                        .cloned()
                        .ok_or(EmbeddingFailureV1::ReceiptInvalid);
                }
            }
            Ok(EmbeddingPointAddressV1 {
                origin: origin.into(),
                ordinal,
            })
        })
        .collect()
}

/// Assemble the logical result from independently resolved immutable results
/// and the metered response for the missing subset. No storage or paid effect.
/// The caller must attest the receipts before invoking this function.
pub fn assemble_reuse(
    request: &EmbeddingRequestV1,
    resolved: &[(EmbeddingReferenceV1, EmbeddingSetV1)],
    fresh: Option<&EmbeddingSetV1>,
    tenant: &str,
) -> Result<EmbeddingSetV1, EmbeddingFailureV1> {
    use EmbeddingFailureV1 as Failure;
    let references: Vec<_> = resolved
        .iter()
        .map(|(reference, _)| reference.clone())
        .collect();
    let plan = plan_reuse(request, &references, tenant)?;
    match (&plan.missing_request, fresh) {
        (None, None) => {}
        (Some(missing), Some(fresh)) => fresh.validate_for(missing, tenant)?,
        _ => return Err(Failure::ReceiptInvalid),
    }
    let mut fresh_items = fresh.into_iter().flat_map(|set| set.items.iter());
    let mut items = Vec::with_capacity(plan.slots.len());
    for (identity, slot) in request.identities(tenant)?.into_iter().zip(plan.slots) {
        let vector = match slot {
            Some(point) => {
                let (reference, result) = resolved
                    .iter()
                    .find(|(reference, _)| reference == &point.reference)
                    .ok_or(Failure::ReceiptInvalid)?;
                reference.verify(result, tenant)?;
                let item = result
                    .items
                    .get(point.ordinal)
                    .ok_or(Failure::ReceiptInvalid)?;
                if !equivalent_input(&identity, &item.identity) {
                    return Err(Failure::ReceiptInvalid);
                }
                item.vector.clone()
            }
            None => fresh_items
                .next()
                .ok_or(Failure::ReceiptInvalid)?
                .vector
                .clone(),
        };
        // Always bind the NEW item key and evidence lineage, even when the
        // computational input and previously paid coordinates are identical.
        items.push(EmbeddedItemV1 { identity, vector });
    }
    if fresh_items.next().is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    let result = EmbeddingSetV1 {
        scope: request.scope.clone(),
        profile: request.profile,
        items,
    };
    result.validate_for(request, tenant)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::operations::FactSourceV1;
    use truth_domain::vector_embedding_contract::{
        EmbeddingDimensionV1, EmbeddingDocumentV1, EmbeddingModelV1, EmbeddingProfileV1,
        EmbeddingTextV1,
    };

    fn item(key: &str, text: &str) -> EmbeddingTextV1 {
        EmbeddingTextV1 {
            key: key.into(),
            text: text.into(),
            source: None,
        }
    }

    fn request(corpus: EmbeddingCorpusV1) -> EmbeddingRequestV1 {
        let model = match &corpus {
            EmbeddingCorpusV1::Text { .. } => EmbeddingModelV1::Voyage4,
            EmbeddingCorpusV1::Contextual { .. } => EmbeddingModelV1::VoyageContext4,
        };
        EmbeddingRequestV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: EmbeddingProfileV1 {
                model,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Document,
            },
            corpus,
        }
    }

    fn reference(request: &EmbeddingRequestV1, origin: &str) -> EmbeddingReferenceV1 {
        let result = EmbeddingSetV1 {
            scope: request.scope.clone(),
            profile: request.profile,
            items: request
                .identities("tenant")
                .unwrap()
                .into_iter()
                .map(|identity| EmbeddedItemV1 {
                    identity,
                    vector: vec![0.0625; 256],
                })
                .collect(),
        };
        EmbeddingReferenceV1::from_result(b"fixture request", &result, origin, "tenant").unwrap()
    }

    #[test]
    fn text_reuse_survives_reordering_and_new_source_revision() {
        let old = request(EmbeddingCorpusV1::Text {
            items: vec![item("first", "Oak"), item("second", "Pine")],
        });
        let saved = reference(&old, &"a".repeat(64));
        let mut pine = item("new-pine", "Pine");
        pine.source = Some(FactSourceV1 {
            source_key: "https://example.test/manual".into(),
            snapshot_ref: "rev-2".into(),
            section_id: "1".into(),
        });
        let new = request(EmbeddingCorpusV1::Text {
            items: vec![pine, item("changed", "Birch"), item("new-oak", "Oak")],
        });
        let plan = plan_reuse(&new, std::slice::from_ref(&saved), "tenant").unwrap();
        assert_eq!(plan.slots[0].as_ref().unwrap().ordinal, 1);
        assert!(plan.slots[1].is_none());
        assert_eq!(plan.slots[2].as_ref().unwrap().ordinal, 0);
        let missing = plan.missing_request.unwrap();
        assert_eq!(
            missing.corpus,
            EmbeddingCorpusV1::Text {
                items: vec![item("changed", "Birch")]
            }
        );
        let complete = plan_reuse(&old, &[saved], "tenant").unwrap();
        assert!(complete.missing_request.is_none());
        assert!(complete.slots.iter().all(Option::is_some));
    }

    #[test]
    fn contextual_change_invalidates_whole_document_not_other_documents() {
        let old = request(EmbeddingCorpusV1::Contextual {
            documents: vec![
                EmbeddingDocumentV1 {
                    key: "manual".into(),
                    chunks: vec![item("a", "Oak"), item("b", "Table")],
                },
                EmbeddingDocumentV1 {
                    key: "other".into(),
                    chunks: vec![item("c", "Chair")],
                },
            ],
        });
        let saved = reference(&old, &"a".repeat(64));
        let mut new = old.clone();
        let EmbeddingCorpusV1::Contextual { documents } = &mut new.corpus else {
            unreachable!()
        };
        documents[0].chunks[1].text = "Desk".into();
        let changed = documents[0].clone();
        let plan = plan_reuse(&new, &[saved], "tenant").unwrap();
        assert!(plan.slots[0].is_none());
        assert!(plan.slots[1].is_none());
        assert_eq!(plan.slots[2].as_ref().unwrap().ordinal, 2);
        assert_eq!(
            plan.missing_request.unwrap().corpus,
            EmbeddingCorpusV1::Contextual {
                documents: vec![changed]
            }
        );
    }

    #[test]
    fn assembly_keeps_new_lineage_and_rejects_missing_or_tampered_results() {
        let old = request(EmbeddingCorpusV1::Text {
            items: vec![item("old-key", "Oak")],
        });
        let saved = reference(&old, &"a".repeat(64));
        let stored = EmbeddingSetV1 {
            scope: old.scope.clone(),
            profile: old.profile,
            items: vec![EmbeddedItemV1 {
                identity: old.identities("tenant").unwrap().remove(0),
                vector: vec![0.0625; 256],
            }],
        };
        let mut oak = item("new-key", "Oak");
        oak.source = Some(FactSourceV1 {
            source_key: "https://example.test/manual".into(),
            snapshot_ref: "rev-2".into(),
            section_id: "1".into(),
        });
        let new = request(EmbeddingCorpusV1::Text {
            items: vec![item("new", "Pine"), oak],
        });
        let plan = plan_reuse(&new, std::slice::from_ref(&saved), "tenant").unwrap();
        let missing = plan.missing_request.unwrap();
        let mut vector = vec![0.0; 256];
        vector[0] = 1.0;
        let fresh = EmbeddingSetV1 {
            scope: missing.scope.clone(),
            profile: missing.profile,
            items: vec![EmbeddedItemV1 {
                identity: missing.identities("tenant").unwrap().remove(0),
                vector,
            }],
        };
        let resolved = vec![(saved, stored)];
        let result = assemble_reuse(&new, &resolved, Some(&fresh), "tenant").unwrap();
        assert_eq!(result.items[0].vector, fresh.items[0].vector);
        assert_eq!(result.items[1].vector, resolved[0].1.items[0].vector);
        assert_eq!(result.items[1].identity.key, "new-key");
        assert_eq!(
            result.items[1]
                .identity
                .source
                .as_ref()
                .unwrap()
                .snapshot_ref,
            "rev-2"
        );
        assert!(assemble_reuse(&new, &resolved, None, "tenant").is_err());
        let mut damaged = resolved;
        damaged[0].1.items[0].vector[0] = 0.125;
        assert!(assemble_reuse(&new, &damaged, Some(&fresh), "tenant").is_err());
    }

    #[test]
    fn scope_profile_and_invalid_receipts_never_authorize_reuse() {
        let input = request(EmbeddingCorpusV1::Text {
            items: vec![item("a", "Oak")],
        });
        let saved = reference(&input, &"a".repeat(64));
        let mut foreign = saved.clone();
        foreign.scope.site_key = "another-site".into();
        let mut other_mode = saved.clone();
        other_mode.profile.mode = EmbeddingModeV1::Query;
        let mut other_dimension = saved.clone();
        other_dimension.profile.dimension = EmbeddingDimensionV1::D512;
        let plan = plan_reuse(&input, &[foreign, other_mode, other_dimension], "tenant").unwrap();
        assert_eq!(plan.missing_request, Some(input.clone()));
        assert!(plan.slots[0].is_none());
        let mut invalid = saved;
        invalid.result_sha256 = "bad".into();
        assert!(plan_reuse(&input, &[invalid], "tenant").is_err());
    }
}
