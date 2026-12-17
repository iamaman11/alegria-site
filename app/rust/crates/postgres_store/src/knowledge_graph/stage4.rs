use super::*;
use projection_contracts::graph::stage4::{GraphRevisionDiffV2, DEPENDENCY_SCHEMA_V2};

pub struct PrepareSiteGraphV2;

impl Operation for PrepareSiteGraphV2 {
    type Input = PrepareSiteGraphV1;
    type Output = GraphSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = PrepareSiteGraph::contract();
        contract.reference = operation_protocol::OperationRef {
            id: "graph.site.prepare".into(),
            revision: 2,
        };
        contract
    }
}

pub struct CompareGraphRevisionsV2;

impl Operation for CompareGraphRevisionsV2 {
    type Input = CompareGraphRevisionsV1;
    type Output = GraphRevisionDiffV2;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = CompareGraphRevisions::contract();
        contract.reference = operation_protocol::OperationRef {
            id: "graph.revisions.compare".into(),
            revision: 2,
        };
        contract
            .outputs
            .get_mut(&operation_protocol::PortId::from("output"))
            .expect("graph comparison output")
            .id = "graph.revision_diff".into();
        contract
    }
}

pub async fn prepare_site_graph_v2(
    pool: &PgPool,
    request: &PrepareSiteGraphV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<GraphSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    prepare_graph_snapshot(
        pool,
        GraphSourceScope::Site(&request.scope),
        GraphCorpusV1::SiteRevision,
        run,
        dispatch_key,
        true,
    )
    .await
}

pub(super) fn version(snapshot: &GraphSnapshotV1) -> u8 {
    if snapshot
        .nodes
        .iter()
        .any(|node| node.id.kind == GraphNodeKindV1::Entity && node.id.key == DEPENDENCY_SCHEMA_V2)
    {
        2
    } else {
        1
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DependencyBlock {
    block_key: String,
    citations: Vec<AuthoredKnowledge>,
    media: Vec<CmsMediaBinding>,
    link_targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CmsMediaBinding {
    asset_key: String,
    revision: u64,
    variant: String,
    storage_key: String,
    content_hash: String,
}

pub(super) fn add_dependencies(
    site: &mut HistoryGraph,
    pages: &BTreeMap<String, InventoryPage>,
    page_ids: &BTreeMap<String, GraphNodeIdV1>,
) -> Result<(), Failure> {
    site_identity(site, GraphNodeKindV1::Entity, DEPENDENCY_SCHEMA_V2)?;
    for page in pages.values() {
        let locale = site_identity(site, GraphNodeKindV1::Locale, &page.locale)?;
        let route = route_node(site, &page.canonical_path)?;
        let market = page
            .market
            .as_deref()
            .map(|value| site_identity(site, GraphNodeKindV1::Entity, &format!("market:{value}")))
            .transpose()?;
        let lifecycle = site_identity(
            site,
            GraphNodeKindV1::Entity,
            &format!("lifecycle:{}", page.lifecycle_state),
        )?;
        if let Some(revision) = &page.current_revision {
            let page_id = page_revision(page, &revision.revision_id);
            site.relate(&page_id, &route, GraphRelationV1::About)?;
            site.relate(&page_id, &locale, GraphRelationV1::About)?;
            site.relate(&page_id, &lifecycle, GraphRelationV1::About)?;
            if let Some(market) = &market {
                site.relate(&page_id, market, GraphRelationV1::About)?;
            }
            add_block_dependencies(site, &page_id, &page.current_blocks, page_ids)?;
        }

        let Some(published) = &page.published else {
            continue;
        };
        let observed_path = published
            .observed_path
            .as_deref()
            .ok_or(Failure::ReceiptInvalid)?;
        let observed_route = route_node(site, observed_path)?;
        let page_id = page_revision(page, &published.revision_id);
        let origin = GraphOriginV1 {
            owner: "publication_runtime".into(),
            artifact_key: format!("publishing-{}", published.delivery_key),
            revision: published.verification_key.clone(),
            content_hash: published.html_sha256.clone(),
        };
        if page.current_revision_id.as_ref() != Some(&published.revision_id) {
            site.relate_origin(
                &page_id,
                &observed_route,
                GraphRelationV1::About,
                GraphEvidenceV1::Confirmed,
                origin.clone(),
            )?;
            site.relate(&page_id, &locale, GraphRelationV1::About)?;
            site.relate(&page_id, &lifecycle, GraphRelationV1::About)?;
            if let Some(market) = &market {
                site.relate(&page_id, market, GraphRelationV1::About)?;
            }
            add_block_dependencies(site, &page_id, &page.published_blocks, page_ids)?;
        }
        for target in &published.targets {
            let observed = pages
                .get(&target.page_node_key)
                .and_then(|page| page.published.as_ref())
                .and_then(|publication| publication.observed_path.as_deref())
                .ok_or(Failure::ReceiptInvalid)?;
            let target_route = route_node(site, observed)?;
            site.relate_origin(
                &page_id,
                &target_route,
                GraphRelationV1::LinksTo,
                GraphEvidenceV1::Confirmed,
                origin.clone(),
            )?;
        }
    }
    Ok(())
}

fn page_revision(page: &InventoryPage, revision: &str) -> GraphNodeIdV1 {
    GraphNodeIdV1 {
        kind: GraphNodeKindV1::PageRevision,
        key: page.key.clone(),
        revision: revision.into(),
    }
}

fn route_node(site: &mut HistoryGraph, path: &str) -> Result<GraphNodeIdV1, Failure> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['\\', '?', '#'])
        || path.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Failure::ReceiptInvalid);
    }
    site_identity(site, GraphNodeKindV1::Entity, path)
}

fn site_identity(
    site: &mut HistoryGraph,
    kind: GraphNodeKindV1,
    key: &str,
) -> Result<GraphNodeIdV1, Failure> {
    let identity = digest(&(&site.context, kind, key))?;
    site.insert_node(GraphNodeV1 {
        id: GraphNodeIdV1 {
            kind,
            key: key.into(),
            revision: identity.clone(),
        },
        origin: GraphOriginV1 {
            owner: "postgres_store".into(),
            artifact_key: format!("{}|{}|{identity}", site.context, kind.as_str()),
            revision: identity.clone(),
            content_hash: identity,
        },
    })
}

fn add_block_dependencies(
    site: &mut HistoryGraph,
    page: &GraphNodeIdV1,
    blocks: &[DependencyBlock],
    page_ids: &BTreeMap<String, GraphNodeIdV1>,
) -> Result<(), Failure> {
    let origin = site
        .nodes
        .get(page)
        .ok_or(Failure::ReceiptInvalid)?
        .origin
        .clone();
    for block in blocks {
        if block.citations.is_empty() && block.media.is_empty() && block.link_targets.is_empty() {
            continue;
        }
        let block_id = site.insert_node(GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind: GraphNodeKindV1::Entity,
                key: format!("block:{}", block.block_key),
                revision: digest(&(page, &block.block_key))?,
            },
            origin: origin.clone(),
        })?;
        site.relate(page, &block_id, GraphRelationV1::DependsOn)?;
        for AuthoredKnowledge::Knowledge {
            context_key,
            claim_key,
            revision,
            receipt_hash,
        } in &block.citations
        {
            let target = GraphNodeIdV1 {
                kind: GraphNodeKindV1::Knowledge,
                key: format!("{context_key}|{}", digest(claim_key)?),
                revision: revision.to_string(),
            };
            let knowledge = site.nodes.get(&target).ok_or(Failure::ReceiptInvalid)?;
            if &knowledge.origin.content_hash != receipt_hash
                || knowledge.origin.artifact_key
                    != format!("{context_key}|verified_knowledge|{claim_key}")
            {
                return Err(Failure::ReceiptInvalid);
            }
            // The V1 page-level edge summarizes this same authored basis.
            // V2 retains the exact citation path through its editorial block.
            site.edges.remove(&GraphEdgeV1 {
                from: page.clone(),
                to: target.clone(),
                relation: GraphRelationV1::DependsOn,
                evidence: GraphEvidenceV1::Confirmed,
                origin: origin.clone(),
            });
            site.relate(&block_id, &target, GraphRelationV1::Cites)?;
        }
        for binding in &block.media {
            if binding.revision == 0 || !is_sha256(&binding.content_hash) {
                return Err(Failure::ReceiptInvalid);
            }
            let file = site.insert_node(GraphNodeV1 {
                id: GraphNodeIdV1 {
                    kind: GraphNodeKindV1::Media,
                    key: binding.asset_key.clone(),
                    revision: format!("{}:{}", binding.revision, digest(&binding.variant)?),
                },
                origin: GraphOriginV1 {
                    owner: "postgres_store".into(),
                    artifact_key: binding.asset_key.clone(),
                    revision: binding.revision.to_string(),
                    content_hash: binding.content_hash.clone(),
                },
            })?;
            site.relate(&block_id, &file, GraphRelationV1::UsesMedia)?;
        }
        for target in &block.link_targets {
            // The owned page inventory is the visibility boundary. A
            // reference outside it grants no read access to that target.
            if let Some(target) = page_ids.get(target) {
                site.relate_origin(
                    page,
                    target,
                    GraphRelationV1::LinksTo,
                    GraphEvidenceV1::Confirmed,
                    origin.clone(),
                )?;
            }
        }
    }
    Ok(())
}

/// Returns one bounded slice of the exact PostgreSQL receipt. The existing
/// receipt function rechecks source policy and ownership on every call.
pub async fn read_site_graph_receipt_page(
    pool: &PgPool,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
    index: u32,
) -> Result<operation_protocol::owner_artifact_pages::OwnerArtifactPageV1, Failure> {
    use operation_protocol::owner_artifact_pages::{
        ArtifactPageError, OwnerArtifactPageV1, OWNER_ARTIFACT_PAGE_BYTES,
        OWNER_PAGED_ARTIFACT_BYTES,
    };

    if index as usize >= OWNER_PAGED_ARTIFACT_BYTES / OWNER_ARTIFACT_PAGE_BYTES {
        return Err(Failure::ReceiptInvalid);
    }
    let offset = index as usize * OWNER_ARTIFACT_PAGE_BYTES;
    let (size, digest, body): (Option<i32>, Option<Vec<u8>>, Option<Vec<u8>>) = sqlx::query_as(
        "WITH receipt AS MATERIALIZED (
            SELECT pipeline.knowledge_graph_receipt_v1($1,$2,$3,$4,$5,$6,NULL) AS bytes
        )
        SELECT octet_length(bytes),
            CASE WHEN octet_length(bytes) <= $7 THEN sha256(bytes) END,
            CASE WHEN octet_length(bytes) <= $7 THEN substring(bytes, $8, $9) END
        FROM receipt",
    )
    .bind(run.run_id)
    .bind(run.parent_run)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .bind(run.instance)
    .bind(dispatch_key)
    .bind(OWNER_PAGED_ARTIFACT_BYTES as i32)
    .bind((offset + 1) as i32)
    .bind(OWNER_ARTIFACT_PAGE_BYTES as i32)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    let size = size.ok_or(Failure::ReceiptInvalid)? as usize;
    if size > OWNER_PAGED_ARTIFACT_BYTES {
        return Err(Failure::ResultTooLarge);
    }
    let digest = digest
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(Failure::ReceiptInvalid)?;
    OwnerArtifactPageV1::new(index, size, digest, &body.ok_or(Failure::ReceiptInvalid)?).map_err(
        |error| match error {
            ArtifactPageError::TooLarge => Failure::ResultTooLarge,
            ArtifactPageError::Incomplete => Failure::ReceiptInvalid,
        },
    )
}
