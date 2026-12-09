//! Provider-free peer analysis of an explicitly supplied embedding set.
//! Similarity is advisory evidence, never verified Truth or proof of duplicate content.
use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{IdempotencyPolicy, Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::vector_embedding_contract::{
    EmbeddedItemV1, EmbeddingFailureV1, EmbeddingIdentityV1, EmbeddingModeV1,
    EmbeddingPointAddressV1, EmbeddingProfileV1, EmbeddingReferenceV1, EmbeddingSetV1,
};
use crate::vector_sources::source_point_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityPolicyV1 {
    /// Minimum cosine similarity, in basis points of one.
    pub threshold_bps: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityPairV1 {
    pub left: String,
    pub right: String,
    /// Signed cosine in [-1, 1], not probability or provider relevance.
    pub cosine: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityReportV1 {
    pub scope: crate::knowledge_model::KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub policy: SimilarityPolicyV1,
    pub identities: Vec<EmbeddingIdentityV1>,
    pub pairs: Vec<SimilarityPairV1>,
    /// Complete-link groups, including singleton items, in stable key order.
    pub groups: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimilarityInputV1 {
    pub embeddings: EmbeddingSetV1,
    pub policy: SimilarityPolicyV1,
}

pub struct AnalyzePeerSimilarity;

impl Operation for AnalyzePeerSimilarity {
    type Input = SimilarityInputV1;
    type Output = SimilarityReportV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.vector_similarity.analyze",
            "semantic_extraction",
            &[
                ("embeddings", "knowledge.embedding_set"),
                ("policy", "knowledge.similarity_policy"),
            ],
            ("output", "knowledge.similarity_report"),
            None,
        )
    }
}

impl OwnerPureOperation for AnalyzePeerSimilarity {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        analyze_peer_similarity(
            &input.embeddings,
            &input.embeddings.scope.tenant_id,
            input.policy,
        )
    }
}

fn cosine(left: &EmbeddedItemV1, right: &EmbeddedItemV1) -> f64 {
    let (dot, a, b) =
        left.vector
            .iter()
            .zip(&right.vector)
            .fold((0.0, 0.0, 0.0), |(dot, a, b), (&x, &y)| {
                let (x, y) = (f64::from(x), f64::from(y));
                (dot + x * y, a + x * x, b + y * y)
            });
    (dot / (a.sqrt() * b.sqrt())).clamp(-1.0, 1.0)
}

/// Deterministic greedy complete-link grouping. All pairs in a group must
/// meet the threshold; a chain of overlapping neighbors cannot bridge
/// unrelated items. This is not a globally optimal partition.
pub fn analyze_peer_similarity(
    set: &EmbeddingSetV1,
    tenant: &str,
    policy: SimilarityPolicyV1,
) -> Result<SimilarityReportV1, EmbeddingFailureV1> {
    set.validate(tenant)?;
    if set.profile.mode != EmbeddingModeV1::Peer || policy.threshold_bps > 10_000 {
        return Err(EmbeddingFailureV1::InvalidProfile);
    }
    let threshold = f64::from(policy.threshold_bps) / 10_000.0;
    let mut items: Vec<_> = set.items.iter().collect();
    items.sort_by(|a, b| a.identity.key.cmp(&b.identity.key));
    let mut scores = vec![vec![1.0; items.len()]; items.len()];
    let mut pairs = Vec::new();
    for (i, left) in items.iter().enumerate() {
        for (j, right) in items.iter().enumerate().skip(i + 1) {
            let score = cosine(left, right);
            scores[i][j] = score;
            scores[j][i] = score;
            if score >= threshold {
                pairs.push(SimilarityPairV1 {
                    left: left.identity.key.clone(),
                    right: right.identity.key.clone(),
                    cosine: score,
                });
            }
        }
    }
    Ok(SimilarityReportV1 {
        scope: set.scope.clone(),
        profile: set.profile,
        policy,
        identities: items.iter().map(|item| item.identity.clone()).collect(),
        pairs,
        groups: complete_link_groups(
            &scores,
            threshold,
            &items
                .iter()
                .map(|i| i.identity.key.clone())
                .collect::<Vec<_>>(),
        ),
    })
}

/// Maximum explicitly selected logical items per complete matrix. This
/// is an execution bound, not a limit on the corpus or site.
pub const MAX_SOURCE_MATRIX_ITEMS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceMatrixRequestV1 {
    pub references: Vec<EmbeddingReferenceV1>,
    pub policy: SimilarityPolicyV1,
}

impl SourceMatrixRequestV1 {
    /// Logical identities in input order. Document mode uses canonical
    /// section keys; peer mode retains caller-assigned distinct item keys.
    /// Peer items can share a confirmed physical vector after exact reuse.
    pub fn identities(&self, tenant: &str) -> Result<Vec<EmbeddingIdentityV1>, EmbeddingFailureV1> {
        self.identities_bounded(tenant, MAX_SOURCE_MATRIX_ITEMS)
    }

    fn identities_bounded(
        &self,
        tenant: &str,
        max_items: usize,
    ) -> Result<Vec<EmbeddingIdentityV1>, EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        let first = self.references.first().ok_or(Failure::InvalidCorpus)?;
        if self.references.len() > max_items || self.policy.threshold_bps > 10_000 {
            return Err(Failure::InvalidCorpus);
        }
        let document = match first.profile.mode {
            EmbeddingModeV1::Document => true,
            EmbeddingModeV1::Peer => false,
            EmbeddingModeV1::Query => return Err(Failure::InvalidProfile),
        };
        let mut identities = Vec::new();
        let mut sections = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        let mut keys = BTreeSet::new();
        for reference in &self.references {
            if reference.scope != first.scope || reference.profile != first.profile {
                return Err(Failure::InvalidProfile);
            }
            if document {
                reference.validate_source(tenant)?;
            } else {
                reference.validate(tenant)?;
            }
            for (identity, address) in reference.items.iter().zip(&reference.points) {
                if document {
                    let source = identity.source.as_ref().ok_or(Failure::InvalidCorpus)?;
                    if !sections.insert((
                        &source.source_key,
                        &source.snapshot_ref,
                        &source.section_id,
                    )) || !addresses.insert((&address.origin, address.ordinal))
                    {
                        return Err(Failure::InvalidCorpus);
                    }
                } else if identity.source.is_some() {
                    return Err(Failure::InvalidCorpus);
                }
                let mut identity = identity.clone();
                if document {
                    identity.key = source_point_id(&reference.scope, reference.profile, &identity)?;
                }
                if !keys.insert(identity.key.clone()) {
                    return Err(Failure::InvalidCorpus);
                }
                identities.push(identity);
                if identities.len() > max_items {
                    return Err(Failure::InvalidCorpus);
                }
            }
        }
        if !(2..=max_items).contains(&identities.len()) {
            return Err(Failure::InvalidCorpus);
        }
        Ok(identities)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), EmbeddingFailureV1> {
        self.identities(tenant).map(|_| ())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceMatrixPairV1 {
    pub left: String,
    pub right: String,
    /// Dot product of confirmed unit vectors, not a probability.
    pub cosine: f64,
    pub exact_text_match: bool,
    /// True only when both document items have the same source key.
    /// Peer items have no source. Neither overlap nor exact text equality
    /// implies SEO cannibalization.
    pub same_source: bool,
}

/// An exact logical item in a confirmed embedding result. Its physical
/// address may be shared with another logical peer item through reuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixMemberLineageV1 {
    pub item_key: String,
    pub origin: String,
    pub request_sha256: String,
    pub result_sha256: String,
    pub result_ordinal: usize,
    pub point: EmbeddingPointAddressV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatrixGroupingAlgorithmV1 {
    CompleteLinkStableKeyV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixGroupRefV1 {
    pub analysis_revision: String,
    pub ordinal: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceMatrixReportV1 {
    pub scope: crate::knowledge_model::KnowledgeScopeV1,
    pub profile: EmbeddingProfileV1,
    pub policy: SimilarityPolicyV1,
    pub input_hash: String,
    /// Content address of the exact result, not a mutable "current" pointer.
    pub analysis_revision: String,
    pub algorithm: MatrixGroupingAlgorithmV1,
    pub identities: Vec<EmbeddingIdentityV1>,
    pub lineage: Vec<MatrixMemberLineageV1>,
    pub compared_pairs: usize,
    /// Every unordered pair over the explicit selection, even below threshold.
    pub pairs: Vec<SourceMatrixPairV1>,
    pub groups: Vec<Vec<String>>,
}

/// Explicit resource bound for one exact quadratic assembly, not the
/// size of a site's semantic corpus. Native requests still contain <=32 items.
pub const MAX_CORPUS_MATRIX_ITEMS: usize = 256;
pub const MAX_CORPUS_MATRIX_REPORTS: usize = 496;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixCorpusV1 {
    pub references: Vec<EmbeddingReferenceV1>,
    pub policy: SimilarityPolicyV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixCorpusCoverageV1 {
    pub plan_hash: String,
    pub selected_members: usize,
    pub required_pairs: usize,
    pub covered_pairs: usize,
    pub required_matrices: usize,
    pub confirmed_matrices: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatrixCorpusProgressV1 {
    Pending {
        coverage: MatrixCorpusCoverageV1,
        next_request: Box<SourceMatrixRequestV1>,
    },
    Complete {
        coverage: MatrixCorpusCoverageV1,
        analysis_revision: String,
        scope: crate::knowledge_model::KnowledgeScopeV1,
        profile: EmbeddingProfileV1,
        policy: SimilarityPolicyV1,
        algorithm: MatrixGroupingAlgorithmV1,
        matrix_revisions: Vec<String>,
        groups: Vec<Vec<String>>,
    },
}

struct CorpusMatrixPlan {
    keys: Vec<String>,
    requests: Vec<SourceMatrixRequestV1>,
    hash: String,
}

fn matrix_request_hash(request: &SourceMatrixRequestV1) -> Result<String, EmbeddingFailureV1> {
    let bytes = serde_json::to_vec(request).map_err(|_| EmbeddingFailureV1::InvalidCorpus)?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

impl MatrixCorpusV1 {
    fn plan(&self, tenant: &str) -> Result<CorpusMatrixPlan, EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        let selection = SourceMatrixRequestV1 {
            references: self.references.clone(),
            policy: self.policy,
        };
        let mut keys: Vec<_> = selection
            .identities_bounded(tenant, MAX_CORPUS_MATRIX_ITEMS)?
            .into_iter()
            .map(|item| item.key)
            .collect();
        keys.sort();
        let bytes = serde_json::to_vec(&("matrix-corpus-plan-v1", self))
            .map_err(|_| Failure::InvalidCorpus)?;
        if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES / 2 {
            return Err(Failure::BudgetExceeded);
        }
        let hash = blake3::hash(&bytes).to_hex().to_string();
        if keys.len() <= MAX_SOURCE_MATRIX_ITEMS {
            return Ok(CorpusMatrixPlan {
                keys,
                requests: vec![selection],
                hash,
            });
        }
        // Never split or fabricate a confirmed embedding manifest. Pack
        // whole receipts into half-matrix blocks, then compare every pair.
        let mut blocks: Vec<Vec<EmbeddingReferenceV1>> = Vec::new();
        let mut used = 0;
        for reference in &self.references {
            if blocks.is_empty() || used + reference.items.len() > MAX_SOURCE_MATRIX_ITEMS / 2 {
                blocks.push(Vec::new());
                used = 0;
            }
            blocks
                .last_mut()
                .ok_or(Failure::InvalidCorpus)?
                .push(reference.clone());
            used += reference.items.len();
        }
        let mut requests = Vec::new();
        for (i, left) in blocks.iter().enumerate() {
            for right in blocks.iter().skip(i + 1) {
                let request = SourceMatrixRequestV1 {
                    references: left.iter().chain(right).cloned().collect(),
                    policy: self.policy,
                };
                request.validate(tenant)?;
                requests.push(request);
            }
        }
        if requests.is_empty() || requests.len() > MAX_CORPUS_MATRIX_REPORTS {
            return Err(Failure::BudgetExceeded);
        }
        Ok(CorpusMatrixPlan {
            keys,
            requests,
            hash,
        })
    }

    pub fn matrix_count(&self, tenant: &str) -> Result<usize, EmbeddingFailureV1> {
        Ok(self.plan(tenant)?.requests.len())
    }

    /// The caller loads exact, independently authenticated saved reports.
    /// No missing pair is interpreted as zero, and no partial grouping is
    /// promoted to a complete corpus result.
    pub fn assemble<'a>(
        &self,
        tenant: &str,
        reports: impl IntoIterator<Item = &'a SourceMatrixReportV1>,
    ) -> Result<MatrixCorpusProgressV1, EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        let plan = self.plan(tenant)?;
        let n = plan.keys.len();
        let expected = plan
            .requests
            .iter()
            .enumerate()
            .map(|(i, request)| Ok((matrix_request_hash(request)?, i)))
            .collect::<Result<BTreeMap<_, _>, Failure>>()?;
        if expected.len() != plan.requests.len() {
            return Err(Failure::ReceiptInvalid);
        }
        let positions: BTreeMap<_, _> = plan
            .keys
            .iter()
            .enumerate()
            .map(|(i, key)| (key.as_str(), i))
            .collect();
        let mut matrix = vec![vec![None; n]; n];
        for (i, row) in matrix.iter_mut().enumerate() {
            row[i] = Some(1.0);
        }
        let mut revisions = vec![None; plan.requests.len()];
        let mut covered_pairs = 0;
        for report in reports {
            let &index = expected
                .get(&report.input_hash)
                .ok_or(Failure::ReceiptInvalid)?;
            report.validate_for(&plan.requests[index], tenant)?;
            if revisions[index]
                .replace(report.analysis_revision.clone())
                .is_some()
            {
                return Err(Failure::ReceiptInvalid);
            }
            for pair in &report.pairs {
                let &i = positions
                    .get(pair.left.as_str())
                    .ok_or(Failure::ReceiptInvalid)?;
                let &j = positions
                    .get(pair.right.as_str())
                    .ok_or(Failure::ReceiptInvalid)?;
                if i == j {
                    return Err(Failure::ReceiptInvalid);
                }
                match matrix[i][j] {
                    Some(score) if score != pair.cosine => {
                        return Err(Failure::ReceiptInvalid);
                    }
                    Some(_) => {}
                    None => {
                        matrix[i][j] = Some(pair.cosine);
                        matrix[j][i] = Some(pair.cosine);
                        covered_pairs += 1;
                    }
                }
            }
        }
        let coverage = MatrixCorpusCoverageV1 {
            plan_hash: plan.hash,
            selected_members: n,
            required_pairs: n * (n - 1) / 2,
            covered_pairs,
            required_matrices: revisions.len(),
            confirmed_matrices: revisions.iter().filter(|value| value.is_some()).count(),
        };
        if let Some(index) = revisions.iter().position(Option::is_none) {
            return Ok(MatrixCorpusProgressV1::Pending {
                coverage,
                next_request: Box::new(plan.requests[index].clone()),
            });
        }
        if covered_pairs != coverage.required_pairs {
            return Err(Failure::ReceiptInvalid);
        }
        let scores = matrix
            .into_iter()
            .map(|row| row.into_iter().collect::<Option<Vec<_>>>())
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure::ReceiptInvalid)?;
        let matrix_revisions = revisions
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Failure::ReceiptInvalid)?;
        let groups = complete_link_groups(
            &scores,
            f64::from(self.policy.threshold_bps) / 10_000.0,
            &plan.keys,
        );
        let bytes = serde_json::to_vec(&(
            "matrix-corpus-assembly-v1",
            &coverage.plan_hash,
            &matrix_revisions,
            &groups,
        ))
        .map_err(|_| Failure::ReceiptInvalid)?;
        Ok(MatrixCorpusProgressV1::Complete {
            coverage,
            analysis_revision: blake3::hash(&bytes).to_hex().to_string(),
            scope: self.references[0].scope.clone(),
            profile: self.references[0].profile,
            policy: self.policy,
            algorithm: MatrixGroupingAlgorithmV1::CompleteLinkStableKeyV1,
            matrix_revisions,
            groups,
        })
    }
}

/// Read or assemble exact immutable analysis revisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceMatrixReadV1 {
    pub scope: crate::knowledge_model::KnowledgeScopeV1,
    pub selection: SourceMatrixSelectionV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceMatrixSelectionV1 {
    Exact {
        analysis_revision: String,
    },
    Compare {
        analysis_revision: String,
        previous_revision: String,
    },
    Assemble {
        corpus: MatrixCorpusV1,
        revisions: Vec<String>,
    },
}

impl SourceMatrixReadV1 {
    pub fn revisions(&self) -> Vec<&str> {
        match &self.selection {
            SourceMatrixSelectionV1::Exact { analysis_revision } => vec![analysis_revision],
            SourceMatrixSelectionV1::Compare {
                analysis_revision,
                previous_revision,
            } => vec![previous_revision, analysis_revision],
            SourceMatrixSelectionV1::Assemble { revisions, .. } => {
                revisions.iter().map(String::as_str).collect()
            }
        }
    }

    pub fn validate(
        &self,
        tenant: &str,
    ) -> Result<(), crate::knowledge_schema_store::KnowledgeSchemaFailureV1> {
        use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        let valid = |revision: &str| {
            revision.len() == 64
                && revision
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        let revisions = self.revisions();
        if revisions.len() > MAX_CORPUS_MATRIX_REPORTS
            || revisions.iter().any(|revision| !valid(revision))
            || revisions.iter().collect::<BTreeSet<_>>().len() != revisions.len()
        {
            return Err(Failure::InvalidInput);
        }
        if let SourceMatrixSelectionV1::Assemble { corpus, .. } = &self.selection {
            if corpus.references.first().map(|reference| &reference.scope) != Some(&self.scope)
                || revisions.len()
                    > corpus
                        .matrix_count(tenant)
                        .map_err(|_| Failure::InvalidInput)?
            {
                return Err(Failure::InvalidInput);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceMatrixReadResultV1 {
    NotFound,
    Found {
        report: Box<SourceMatrixReportV1>,
        computation_run_id: uuid::Uuid,
        dispatch_key: String,
    },
    ComparisonNotFound {
        missing_revisions: Vec<String>,
    },
    Compared {
        comparison: Box<MatrixRevisionComparisonV1>,
    },
    AssemblyNotFound {
        missing_revisions: Vec<String>,
    },
    Assembled {
        progress: Box<MatrixCorpusProgressV1>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatrixGroupTransitionKindV1 {
    Unchanged,
    MembershipChanged,
    Split,
    Merged,
    Reorganized,
    Disappeared,
    Appeared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixGroupTransitionV1 {
    pub previous_groups: Vec<MatrixGroupRefV1>,
    pub current_groups: Vec<MatrixGroupRefV1>,
    pub retained_members: Vec<String>,
    pub kind: MatrixGroupTransitionKindV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatrixRevisionComparisonV1 {
    pub previous_revision: String,
    pub analysis_revision: String,
    pub previous_profile: EmbeddingProfileV1,
    pub profile: EmbeddingProfileV1,
    pub previous_policy: SimilarityPolicyV1,
    pub policy: SimilarityPolicyV1,
    pub added_members: Vec<String>,
    pub removed_members: Vec<String>,
    /// Same logical key, but changed exact text/source/context identity.
    pub changed_members: Vec<String>,
    pub retained_members: usize,
    pub transitions: Vec<MatrixGroupTransitionV1>,
}

/// Compare two independently verified reports. Links are exact retained
/// identities, not similar wording. Components distinguish split/merge
/// from many-to-many reorganization; no group ID is silently inherited.
pub fn compare_matrix_revisions(
    previous: &SourceMatrixReportV1,
    current: &SourceMatrixReportV1,
) -> Result<MatrixRevisionComparisonV1, EmbeddingFailureV1> {
    use EmbeddingFailureV1 as Failure;
    if previous.scope != current.scope
        || previous.profile.mode != current.profile.mode
        || previous.analysis_revision == current.analysis_revision
    {
        return Err(Failure::InvalidCorpus);
    }
    let old: BTreeMap<_, _> = previous
        .identities
        .iter()
        .map(|item| (item.key.as_str(), item))
        .collect();
    let new: BTreeMap<_, _> = current
        .identities
        .iter()
        .map(|item| (item.key.as_str(), item))
        .collect();
    let mut retained = BTreeSet::new();
    let mut removed_members = Vec::new();
    let mut changed_members = Vec::new();
    for (&key, item) in &old {
        match new.get(key) {
            None => removed_members.push(key.to_owned()),
            Some(other) if item == other => {
                retained.insert(key);
            }
            Some(_) => changed_members.push(key.to_owned()),
        }
    }
    let added_members = new
        .keys()
        .filter(|key| !old.contains_key(**key))
        .map(|key| (*key).to_owned())
        .collect();
    let group_index = |report: &SourceMatrixReportV1| -> BTreeMap<String, usize> {
        report
            .groups
            .iter()
            .enumerate()
            .flat_map(|(i, group)| group.iter().map(move |key| (key.clone(), i)))
            .collect()
    };
    let old_index = group_index(previous);
    let new_index = group_index(current);
    let old_len = previous.groups.len();
    let mut edges = vec![BTreeSet::new(); old_len + current.groups.len()];
    for &key in &retained {
        let a = *old_index.get(key).ok_or(Failure::ReceiptInvalid)?;
        let b = old_len + *new_index.get(key).ok_or(Failure::ReceiptInvalid)?;
        edges[a].insert(b);
        edges[b].insert(a);
    }
    let mut visited = BTreeSet::new();
    let mut transitions = Vec::new();
    for start in 0..edges.len() {
        if !visited.insert(start) {
            continue;
        }
        let mut pending = vec![start];
        let mut a = BTreeSet::new();
        let mut b = BTreeSet::new();
        while let Some(node) = pending.pop() {
            if node < old_len {
                a.insert(node);
            } else {
                b.insert(node - old_len);
            }
            for &next in &edges[node] {
                if visited.insert(next) {
                    pending.push(next);
                }
            }
        }
        let shared: Vec<String> = retained
            .iter()
            .filter(|key| old_index.get(**key).is_some_and(|i| a.contains(i)))
            .map(|key| (*key).to_owned())
            .collect();
        let kind = match (a.len(), b.len()) {
            (0, _) => MatrixGroupTransitionKindV1::Appeared,
            (_, 0) => MatrixGroupTransitionKindV1::Disappeared,
            (1, 1) => {
                let left = *a.first().ok_or(Failure::ReceiptInvalid)?;
                let right = *b.first().ok_or(Failure::ReceiptInvalid)?;
                if previous.groups[left] == current.groups[right]
                    && shared.len() == previous.groups[left].len()
                {
                    MatrixGroupTransitionKindV1::Unchanged
                } else {
                    MatrixGroupTransitionKindV1::MembershipChanged
                }
            }
            (1, _) => MatrixGroupTransitionKindV1::Split,
            (_, 1) => MatrixGroupTransitionKindV1::Merged,
            _ => MatrixGroupTransitionKindV1::Reorganized,
        };
        let previous_groups = a
            .into_iter()
            .map(|ordinal| {
                previous
                    .group_reference(ordinal)
                    .ok_or(Failure::ReceiptInvalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let current_groups = b
            .into_iter()
            .map(|ordinal| {
                current
                    .group_reference(ordinal)
                    .ok_or(Failure::ReceiptInvalid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        transitions.push(MatrixGroupTransitionV1 {
            previous_groups,
            current_groups,
            retained_members: shared,
            kind,
        });
    }
    Ok(MatrixRevisionComparisonV1 {
        previous_revision: previous.analysis_revision.clone(),
        analysis_revision: current.analysis_revision.clone(),
        previous_profile: previous.profile,
        profile: current.profile,
        previous_policy: previous.policy,
        policy: current.policy,
        added_members,
        removed_members,
        changed_members,
        retained_members: retained.len(),
        transitions,
    })
}

pub struct ReadSourceMatrix;

impl Operation for ReadSourceMatrix {
    type Input = SourceMatrixReadV1;
    type Output = SourceMatrixReadResultV1;
    type Failure = crate::knowledge_schema_store::KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.semantic_analysis.read",
            "postgres_store",
            &[("input", "knowledge.source_matrix_read")],
            ("output", "knowledge.source_matrix_read_result"),
            Some("postgres.knowledge.semantic_analysis.read"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

pub struct AnalyzeSourceMatrix;

impl Operation for AnalyzeSourceMatrix {
    type Input = SourceMatrixRequestV1;
    type Output = SourceMatrixReportV1;
    type Failure = EmbeddingFailureV1;

    fn contract() -> OperationContract {
        let mut contract = crate::verified_support_contract::contract(
            "knowledge.source_vectors.analyze",
            "knowledge_vector",
            &[("input", "knowledge.source_matrix_request")],
            ("output", "knowledge.source_matrix_report"),
            Some("qdrant.knowledge.source_vectors.analyze"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

fn complete_link_groups(scores: &[Vec<f64>], threshold: f64, keys: &[String]) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in 0..keys.len() {
        let matching = groups
            .iter_mut()
            .find(|group| group.iter().all(|&j| scores[i][j] >= threshold));
        match matching {
            Some(group) => group.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups
        .into_iter()
        .map(|group| group.into_iter().map(|i| keys[i].clone()).collect())
        .collect()
}

impl SourceMatrixRequestV1 {
    /// The Qdrant adapter supplies a complete symmetric matrix in exact
    /// request order. No absent pair may be treated as zero similarity.
    pub fn report(
        &self,
        scores: &[Vec<f64>],
        tenant: &str,
    ) -> Result<SourceMatrixReportV1, EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        let identities = self.identities(tenant)?;
        let n = identities.len();
        if scores.len() != n || scores.iter().any(|row| row.len() != n) {
            return Err(Failure::ReceiptInvalid);
        }
        for i in 0..n {
            for j in 0..n {
                if !(-1.0..=1.0).contains(&scores[i][j])
                    || scores[i][j] != scores[j][i]
                    || (i == j && scores[i][j] != 1.0)
                {
                    return Err(Failure::ReceiptInvalid);
                }
            }
        }
        let mut order: Vec<_> = (0..n).collect();
        order.sort_by(|&a, &b| identities[a].key.cmp(&identities[b].key));
        let identities: Vec<_> = order.iter().map(|&i| identities[i].clone()).collect();
        let matrix: Vec<Vec<f64>> = order
            .iter()
            .map(|&i| order.iter().map(|&j| scores[i][j]).collect())
            .collect();
        let mut pairs = Vec::with_capacity(n * (n - 1) / 2);
        for (i, left) in identities.iter().enumerate() {
            for (j, right) in identities.iter().enumerate().skip(i + 1) {
                pairs.push(SourceMatrixPairV1 {
                    left: left.key.clone(),
                    right: right.key.clone(),
                    cosine: matrix[i][j],
                    exact_text_match: left.text_hash == right.text_hash,
                    same_source: left
                        .source
                        .as_ref()
                        .zip(right.source.as_ref())
                        .is_some_and(|(a, b)| a.source_key == b.source_key),
                });
            }
        }
        let first = &self.references[0];
        let keys: Vec<_> = identities.iter().map(|item| item.key.clone()).collect();
        let mut lineage = Vec::with_capacity(n);
        for reference in &self.references {
            for (ordinal, point) in reference.points.iter().enumerate() {
                lineage.push(MatrixMemberLineageV1 {
                    item_key: String::new(),
                    origin: reference.origin.clone(),
                    request_sha256: reference.request_sha256.clone(),
                    result_sha256: reference.result_sha256.clone(),
                    result_ordinal: ordinal,
                    point: point.clone(),
                });
            }
        }
        let lineage = order
            .iter()
            .zip(&identities)
            .map(|(&i, identity)| {
                let mut member = lineage[i].clone();
                member.item_key = identity.key.clone();
                member
            })
            .collect();
        let mut report = SourceMatrixReportV1 {
            scope: first.scope.clone(),
            profile: first.profile,
            policy: self.policy,
            input_hash: matrix_request_hash(self)?,
            analysis_revision: String::new(),
            algorithm: MatrixGroupingAlgorithmV1::CompleteLinkStableKeyV1,
            identities,
            lineage,
            compared_pairs: pairs.len(),
            groups: complete_link_groups(
                &matrix,
                f64::from(self.policy.threshold_bps) / 10_000.0,
                &keys,
            ),
            pairs,
        };
        report.analysis_revision = report.content_revision()?;
        Ok(report)
    }
}

impl SourceMatrixReportV1 {
    fn content_revision(&self) -> Result<String, EmbeddingFailureV1> {
        // Exclude the derived revision itself. Include exact input identity,
        // result lineage, scores, policy, grouping algorithm and membership.
        let bytes = serde_json::to_vec(&(
            "source-matrix-report-v1",
            &self.scope,
            self.profile,
            self.policy,
            &self.input_hash,
            self.algorithm,
            &self.identities,
            &self.lineage,
            self.compared_pairs,
            &self.pairs,
            &self.groups,
        ))
        .map_err(|_| EmbeddingFailureV1::ReceiptInvalid)?;
        Ok(blake3::hash(&bytes).to_hex().to_string())
    }

    /// Check the exact input and reconstruct every pair, membership and
    /// content address. This is structural verification, not a substitute
    /// for the trusted owner's exact vector readback or server History.
    pub fn validate_for(
        &self,
        request: &SourceMatrixRequestV1,
        tenant: &str,
    ) -> Result<(), EmbeddingFailureV1> {
        use EmbeddingFailureV1 as Failure;
        let identities = request.identities(tenant)?;
        let n = identities.len();
        if self.compared_pairs != n * (n - 1) / 2 || self.pairs.len() != self.compared_pairs {
            return Err(Failure::ReceiptInvalid);
        }
        let mut scores = vec![vec![1.0; n]; n];
        let mut seen = BTreeSet::new();
        for pair in &self.pairs {
            let i = identities
                .iter()
                .position(|item| item.key == pair.left)
                .ok_or(Failure::ReceiptInvalid)?;
            let j = identities
                .iter()
                .position(|item| item.key == pair.right)
                .ok_or(Failure::ReceiptInvalid)?;
            if i == j || !seen.insert((i.min(j), i.max(j))) {
                return Err(Failure::ReceiptInvalid);
            }
            scores[i][j] = pair.cosine;
            scores[j][i] = pair.cosine;
        }
        if request.report(&scores, tenant)? != *self {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }

    /// Address a group within this immutable analysis, never by its mutable
    /// editor label. Consumers must first verify the report's provenance.
    pub fn group_reference(&self, ordinal: usize) -> Option<MatrixGroupRefV1> {
        self.groups.get(ordinal)?;
        Some(MatrixGroupRefV1 {
            analysis_revision: self.analysis_revision.clone(),
            ordinal,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_model::KnowledgeScopeV1;
    use crate::vector_embedding_contract::{EmbeddingDimensionV1, EmbeddingModelV1};

    fn item(key: &str, x: f32, y: f32) -> EmbeddedItemV1 {
        let mut vector = vec![0.0; 256];
        vector[0] = x;
        vector[1] = y;
        EmbeddedItemV1 {
            identity: EmbeddingIdentityV1 {
                key: key.into(),
                text_hash: blake3::hash(key.as_bytes()).to_hex().to_string(),
                source: None,
                context: None,
            },
            vector,
        }
    }

    fn set() -> EmbeddingSetV1 {
        EmbeddingSetV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            profile: EmbeddingProfileV1 {
                model: EmbeddingModelV1::Voyage4Large,
                dimension: EmbeddingDimensionV1::D256,
                mode: EmbeddingModeV1::Peer,
            },
            items: vec![
                item("a", 1.0, 0.0),
                item("b", 1.0, 1.0),
                item("c", 0.0, 1.0),
                item("d", -1.0, 0.0),
            ],
        }
    }

    #[test]
    fn stable_groups_do_not_bridge_unrelated_neighbors() {
        let mut set = set();
        let policy = SimilarityPolicyV1 {
            threshold_bps: 7000,
        };
        let report = analyze_peer_similarity(&set, "tenant", policy).unwrap();
        assert_eq!(
            report.groups,
            vec![
                vec![String::from("a"), String::from("b")],
                vec![String::from("c")],
                vec![String::from("d")],
            ]
        );
        assert_eq!(report.pairs.len(), 2);
        assert_eq!(report.pairs[1].left, "b");
        assert_eq!(report.pairs[1].right, "c");
        set.items.reverse();
        assert_eq!(
            report,
            analyze_peer_similarity(&set, "tenant", policy).unwrap()
        );
    }

    #[test]
    fn source_matrix_distinguishes_exact_duplicates_and_semantic_overlap() {
        let mut set = set();
        set.profile.mode = EmbeddingModeV1::Document;
        set.items.truncate(3);
        for (index, item) in set.items.iter_mut().enumerate() {
            item.identity.source = Some(crate::operations::FactSourceV1 {
                source_key: format!("authored:source-{index}"),
                snapshot_ref: "rev-1".into(),
                section_id: "0".into(),
            });
        }
        let hash = set.items[0].identity.text_hash.clone();
        set.items[1].identity.text_hash = hash;
        let reference =
            EmbeddingReferenceV1::from_result(b"fixture", &set, &"a".repeat(64), "tenant").unwrap();
        let request = SourceMatrixRequestV1 {
            references: vec![reference],
            policy: SimilarityPolicyV1 {
                threshold_bps: 7500,
            },
        };
        let scores = vec![
            vec![1.0, 0.8, 0.2],
            vec![0.8, 1.0, 0.6],
            vec![0.2, 0.6, 1.0],
        ];
        let report = request.report(&scores, "tenant").unwrap();
        assert_eq!(report.compared_pairs, 3);
        assert_eq!(report.groups.len(), 2);
        let matches: Vec<_> = report
            .pairs
            .iter()
            .filter(|pair| pair.exact_text_match)
            .collect();
        assert_eq!(matches.len(), 1);
        assert!(!matches[0].same_source);
        assert_eq!(matches[0].cosine, 0.8);
        let mut asymmetric = scores;
        asymmetric[0][1] = 0.9;
        assert!(request.report(&asymmetric, "tenant").is_err());
    }

    #[test]
    fn peer_matrix_compares_across_receipts_and_preserves_distinct_keys() {
        let mut first = set();
        let second_items = first.items.split_off(2);
        let mut second = first.clone();
        second.items = second_items;
        let a =
            EmbeddingReferenceV1::from_result(b"first", &first, &"a".repeat(64), "tenant").unwrap();
        let b = EmbeddingReferenceV1::from_result(b"second", &second, &"b".repeat(64), "tenant")
            .unwrap();
        let request = SourceMatrixRequestV1 {
            references: vec![a, b],
            policy: SimilarityPolicyV1 {
                threshold_bps: 7000,
            },
        };
        let scores = vec![
            vec![1.0, 0.8, 0.0, -1.0],
            vec![0.8, 1.0, 0.8, -0.8],
            vec![0.0, 0.8, 1.0, 0.0],
            vec![-1.0, -0.8, 0.0, 1.0],
        ];
        let report = request.report(&scores, "tenant").unwrap();
        assert_eq!(report.compared_pairs, 6);
        assert!(report.pairs.iter().all(|pair| !pair.same_source));
        assert_eq!(report.groups[0], vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(report.groups.len(), 3);
        report.validate_for(&request, "tenant").unwrap();
        assert_eq!(report.lineage.len(), 4);
        assert_eq!(report.lineage[0].item_key, "a");
        assert_eq!(report.lineage[0].origin, "a".repeat(64));
        assert_eq!(report.lineage[2].origin, "b".repeat(64));
        assert_eq!(report.lineage[2].result_ordinal, 0);
        let group = report.group_reference(0).unwrap();
        assert_eq!(group.analysis_revision, report.analysis_revision);
        assert!(report.group_reference(3).is_none());
        assert_eq!(
            report.analysis_revision,
            request.report(&scores, "tenant").unwrap().analysis_revision
        );
        let mut changed_scores = scores.clone();
        changed_scores[0][1] = 0.9;
        changed_scores[1][0] = 0.9;
        let changed_report = request.report(&changed_scores, "tenant").unwrap();
        assert_ne!(report.analysis_revision, changed_report.analysis_revision);
        let mut changed = report.clone();
        changed.lineage[0].result_sha256 = "c".repeat(64);
        assert!(changed.validate_for(&request, "tenant").is_err());
        changed = report.clone();
        changed.pairs[1] = changed.pairs[0].clone();
        assert!(changed.validate_for(&request, "tenant").is_err());
        changed = report.clone();
        changed.groups.reverse();
        assert!(changed.validate_for(&request, "tenant").is_err());
        let mut invalid = request.clone();
        invalid.references[1].items[0].key = "a".into();
        assert!(invalid.validate("tenant").is_err());
        invalid = request;
        invalid.references[1].profile.mode = EmbeddingModeV1::Query;
        assert!(invalid.validate("tenant").is_err());
    }

    #[test]
    fn compares_exact_group_membership_without_inheriting_group_ids() {
        let set = set();
        let reference =
            EmbeddingReferenceV1::from_result(b"fixture", &set, &"a".repeat(64), "tenant").unwrap();
        let request = SourceMatrixRequestV1 {
            references: vec![reference],
            policy: SimilarityPolicyV1 {
                threshold_bps: 7000,
            },
        };
        let scores = vec![
            vec![1.0, 0.8, 0.0, 0.0],
            vec![0.8, 1.0, 0.0, 0.0],
            vec![0.0, 0.0, 1.0, 0.9],
            vec![0.0, 0.0, 0.9, 1.0],
        ];
        let before = request.report(&scores, "tenant").unwrap();
        let mut strict = request.clone();
        strict.policy.threshold_bps = 8500;
        let after = strict.report(&scores, "tenant").unwrap();
        let delta = compare_matrix_revisions(&before, &after).unwrap();
        assert_eq!(delta.retained_members, 4);
        assert!(delta.added_members.is_empty());
        assert_eq!(
            delta.transitions[0].kind,
            MatrixGroupTransitionKindV1::Split
        );
        assert_eq!(delta.transitions[0].current_groups.len(), 2);
        assert_eq!(
            delta.transitions[1].kind,
            MatrixGroupTransitionKindV1::Unchanged
        );
        let reverse = compare_matrix_revisions(&after, &before).unwrap();
        assert_eq!(
            reverse.transitions[0].kind,
            MatrixGroupTransitionKindV1::Merged
        );
        assert!(compare_matrix_revisions(&before, &before).is_err());
        let mut foreign = after.clone();
        foreign.scope.topic_key = "foreign".into();
        assert!(compare_matrix_revisions(&before, &foreign).is_err());
    }

    #[test]
    fn corpus_assembly_requires_all_cross_block_pairs_and_exact_receipts() {
        let mut references = Vec::new();
        for batch in 0..3 {
            let mut embeddings = set();
            embeddings.items = (0..16)
                .map(|i| {
                    let key = format!("query-{batch}-{i:02}");
                    if i % 2 == 0 {
                        item(&key, 1.0, 0.0)
                    } else {
                        item(&key, 0.0, 1.0)
                    }
                })
                .collect();
            let origin = format!("{:064x}", batch + 1);
            references.push(
                EmbeddingReferenceV1::from_result(b"fixture", &embeddings, &origin, "tenant")
                    .unwrap(),
            );
        }
        let corpus = MatrixCorpusV1 {
            references,
            policy: SimilarityPolicyV1 {
                threshold_bps: 9000,
            },
        };
        let mut reports = Vec::new();
        assert_eq!(corpus.matrix_count("tenant").unwrap(), 3);
        for expected_count in [0, 496, 872] {
            let MatrixCorpusProgressV1::Pending {
                coverage,
                next_request,
            } = corpus.assemble("tenant", &reports).unwrap()
            else {
                panic!("incomplete corpus");
            };
            assert_eq!(coverage.required_pairs, 1128);
            assert_eq!(coverage.covered_pairs, expected_count);
            let identities = next_request.identities("tenant").unwrap();
            let scores: Vec<Vec<f64>> = identities
                .iter()
                .map(|a| {
                    identities
                        .iter()
                        .map(|b| {
                            let parity = |key: &str| key.as_bytes().last().unwrap() % 2;
                            if parity(&a.key) == parity(&b.key) {
                                1.0
                            } else {
                                0.0
                            }
                        })
                        .collect()
                })
                .collect();
            reports.push(next_request.report(&scores, "tenant").unwrap());
        }
        let complete = corpus.assemble("tenant", &reports).unwrap();
        let MatrixCorpusProgressV1::Complete {
            coverage, groups, ..
        } = &complete
        else {
            panic!("complete corpus");
        };
        assert_eq!(coverage.covered_pairs, 1128);
        assert_eq!(coverage.confirmed_matrices, 3);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].len(), 24);
        assert_eq!(groups[1].len(), 24);
        reports.reverse();
        assert_eq!(complete, corpus.assemble("tenant", &reports).unwrap());
        reports.push(reports[0].clone());
        assert!(corpus.assemble("tenant", &reports).is_err());
        reports.pop();
        reports[0].pairs.pop();
        assert!(corpus.assemble("tenant", &reports).is_err());
    }

    #[test]
    fn refuses_wrong_scope_profile_threshold_and_invalid_vectors() {
        let mut set = set();
        let policy = SimilarityPolicyV1 {
            threshold_bps: 7000,
        };
        assert!(analyze_peer_similarity(&set, "other", policy).is_err());
        assert!(analyze_peer_similarity(
            &set,
            "tenant",
            SimilarityPolicyV1 {
                threshold_bps: 10_001,
            }
        )
        .is_err());
        set.profile.mode = EmbeddingModeV1::Query;
        assert!(analyze_peer_similarity(&set, "tenant", policy).is_err());
        set.profile.mode = EmbeddingModeV1::Peer;
        set.items[0].vector.fill(0.0);
        assert!(analyze_peer_similarity(&set, "tenant", policy).is_err());
    }
}
