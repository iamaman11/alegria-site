//! Shared structural identity and content-gap policy; transport independent.
pub use primitives::hash::artifact_key as seo_artifact_key;

/// A gap identifies one detector finding for one scope or page and topic.
/// Its reason code is already present in the protobuf contract; translate it
/// to a closed type here, not in individual SQL writers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentGapDetector {
    SerpReliability,
    GraphCoverage,
    ReconcileCoverage,
    MissingVerifiedSupport,
    DuplicateVerifiedEvidence,
}

impl ContentGapDetector {
    pub fn from_reason(reason: &str) -> Option<Self> {
        match reason {
            "low_reliability_serp" => Some(Self::SerpReliability),
            "graph_missing_topic_coverage" => Some(Self::GraphCoverage),
            "global_reconcile_missing_topic" => Some(Self::ReconcileCoverage),
            "page_missing_verified_support" => Some(Self::MissingVerifiedSupport),
            "page_duplicate_verified_evidence" => Some(Self::DuplicateVerifiedEvidence),
            _ => None,
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::SerpReliability => "low_reliability_serp",
            Self::GraphCoverage => "graph_missing_topic_coverage",
            Self::ReconcileCoverage => "global_reconcile_missing_topic",
            Self::MissingVerifiedSupport => "page_missing_verified_support",
            Self::DuplicateVerifiedEvidence => "page_duplicate_verified_evidence",
        }
    }

    pub fn version(self) -> &'static str {
        match self {
            Self::SerpReliability => "serp_reliability@1",
            Self::GraphCoverage => "graph_coverage@1",
            Self::ReconcileCoverage => "reconcile_coverage@1",
            Self::MissingVerifiedSupport => "page_missing_support@1",
            Self::DuplicateVerifiedEvidence => "page_duplicate_evidence@1",
        }
    }

    pub fn valid_owner(self, page: &str) -> bool {
        if page.trim() != page {
            return false;
        }
        match self {
            Self::SerpReliability => page.is_empty(),
            Self::GraphCoverage | Self::ReconcileCoverage => true,
            Self::MissingVerifiedSupport | Self::DuplicateVerifiedEvidence => !page.is_empty(),
        }
    }

    pub fn key(self, scope: &str, page: &str, topic: &str) -> String {
        // Length framing prevents arbitrary topic text containing separators
        // from becoming a different logical identity with the same digest.
        let material = [scope, page, topic, self.version()]
            .iter()
            .map(|part| format!("{}:{part}", part.len()))
            .collect::<String>();
        seo_artifact_key("content_gap", &[&material])
    }
}

pub fn clamp_score(score: f64) -> f64 {
    if score.is_nan() {
        0.0
    } else {
        score.clamp(0.0, 1.0)
    }
}

pub fn is_opaque_topic_identifier(value: &str) -> bool {
    let trimmed = value.trim().strip_prefix("sha256:").unwrap_or(value.trim());
    let hex = trimmed.replace('-', "");
    hex.len() >= 32 && hex.chars().all(|ch| ch.is_ascii_hexdigit())
}
