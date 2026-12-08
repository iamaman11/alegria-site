//! Subject-neutral comparison of supplied source snapshots.
//! No network call, deletion decision, or source trust is inferred.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use source_section_contracts::{DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1};

use crate::operations::{artifact_v1, pure_contract, PureAcquisitionOperation};

const MAX_SECTIONS: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormatV1 {
    Html,
    Pdf,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SectionCoverageV1 {
    Complete,
    Partial,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVersionSnapshotV1 {
    pub source_key: String,
    pub snapshot_ref: String,
    /// Declared raw-content digest, not a proof of the original bytes.
    pub content_hash: String,
    pub observed_at_utc_seconds: u64,
    pub format: SourceFormatV1,
    pub parser_revision: u32,
    pub coverage: SectionCoverageV1,
    pub document: DocumentSectionsV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceUnavailableReasonV1 {
    Network,
    AccessDenied,
    NotFound,
    UnsupportedContent,
    IncompleteCapture,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceComparisonObservationV1 {
    Available {
        version: SourceVersionSnapshotV1,
    },
    Unavailable {
        source_key: String,
        observed_at_utc_seconds: u64,
        reason: SourceUnavailableReasonV1,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceVersionComparisonInputV1 {
    pub previous: SourceVersionSnapshotV1,
    pub current: SourceComparisonObservationV1,
    pub as_of_utc_seconds: u64,
    pub max_age_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceComparisonIssueV1 {
    InvalidPrevious,
    InvalidCurrent,
    SourceMismatch,
    InvalidTimeWindow,
    IncompatibleParser,
    SnapshotIdentityConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuppliedObservationFreshnessV1 {
    Fresh,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeclaredDigestComparisonV1 {
    Same,
    Different,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SectionVersionRefV1 {
    pub heading_path: String,
    pub heading_level: usize,
    pub section_order: usize,
    pub section_type: DocumentSectionTypeV1,
    pub content_hash: String,
}

impl From<&DocumentSectionV1> for SectionVersionRefV1 {
    fn from(section: &DocumentSectionV1) -> Self {
        Self {
            heading_path: section.heading_path.clone(),
            heading_level: section.heading_level,
            section_order: section.section_order,
            section_type: section.section_type,
            content_hash: section.content_hash.clone(),
        }
    }
}

/// A difference at a supplied section position, never a claim of stable
/// cross-version section identity or semantic deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SectionPositionDifferenceV1 {
    pub section_order: usize,
    pub previous: Option<SectionVersionRefV1>,
    pub current: Option<SectionVersionRefV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceVersionComparisonResultV1 {
    Invalid {
        issues: Vec<SourceComparisonIssueV1>,
    },
    Unavailable {
        previous_snapshot_ref: String,
        reason: SourceUnavailableReasonV1,
        observation_freshness: SuppliedObservationFreshnessV1,
    },
    Compared {
        previous_snapshot_ref: String,
        current_snapshot_ref: String,
        declared_digest: DeclaredDigestComparisonV1,
        observation_freshness: SuppliedObservationFreshnessV1,
        /// Conditional on caller-supplied parsing coverage. Empty or partial
        /// sections never establish complete document equivalence.
        section_comparison_complete: bool,
        differences: Vec<SectionPositionDifferenceV1>,
    },
}

pub struct CompareSourceVersions;

impl Operation for CompareSourceVersions {
    type Input = SourceVersionComparisonInputV1;
    type Output = SourceVersionComparisonResultV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "evidence.source_versions.compare",
            "evidence.source_versions.comparison_input",
            artifact_v1("evidence.source_versions.comparison_result"),
        )
    }
}

fn identity_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn sections(version: &SourceVersionSnapshotV1) -> Option<BTreeMap<usize, SectionVersionRefV1>> {
    if !identity_valid(&version.source_key)
        || !identity_valid(&version.snapshot_ref)
        || !digest_valid(&version.content_hash)
        || version.parser_revision == 0
        || version.document.sections.len() > MAX_SECTIONS
    {
        return None;
    }
    let mut result = BTreeMap::new();
    for section in &version.document.sections {
        if section.heading_path.len() > 4096
            || section.heading_level > 6
            || primitives::hash::content_hash_v1(&section.content_md) != section.content_hash
            || result
                .insert(section.section_order, SectionVersionRefV1::from(section))
                .is_some()
        {
            return None;
        }
    }
    // Complete inputs from the existing HTML/PDF parsers are contiguous.
    // A partial observation may deliberately omit positions.
    if version.coverage == SectionCoverageV1::Complete && result.keys().copied().ne(0..result.len())
    {
        return None;
    }
    Some(result)
}

impl PureAcquisitionOperation for CompareSourceVersions {
    fn evaluate(input: &Self::Input) -> Self::Output {
        use SourceComparisonIssueV1 as Issue;
        use SourceVersionComparisonResultV1 as Result;

        let invalid = |issue| Result::Invalid {
            issues: vec![issue],
        };
        let Some(previous) = sections(&input.previous) else {
            return invalid(Issue::InvalidPrevious);
        };
        let (source_key, observed_at) = match &input.current {
            SourceComparisonObservationV1::Available { version } => {
                (&version.source_key, version.observed_at_utc_seconds)
            }
            SourceComparisonObservationV1::Unavailable {
                source_key,
                observed_at_utc_seconds,
                ..
            } => (source_key, *observed_at_utc_seconds),
        };
        if source_key != &input.previous.source_key {
            return invalid(Issue::SourceMismatch);
        }
        if input.max_age_seconds == 0
            || observed_at < input.previous.observed_at_utc_seconds
            || observed_at > input.as_of_utc_seconds
        {
            return invalid(Issue::InvalidTimeWindow);
        }
        let freshness = if input.as_of_utc_seconds - observed_at <= input.max_age_seconds {
            SuppliedObservationFreshnessV1::Fresh
        } else {
            SuppliedObservationFreshnessV1::Stale
        };
        let current = match &input.current {
            SourceComparisonObservationV1::Available { version } => version,
            SourceComparisonObservationV1::Unavailable { reason, .. } => {
                return Result::Unavailable {
                    previous_snapshot_ref: input.previous.snapshot_ref.clone(),
                    reason: *reason,
                    observation_freshness: freshness,
                };
            }
        };
        let Some(observed) = sections(current) else {
            return invalid(Issue::InvalidCurrent);
        };
        if input.previous.snapshot_ref == current.snapshot_ref
            && input.previous.content_hash != current.content_hash
        {
            return invalid(Issue::SnapshotIdentityConflict);
        }
        if input.previous.format != current.format
            || input.previous.parser_revision != current.parser_revision
        {
            return invalid(Issue::IncompatibleParser);
        }
        let complete = input.previous.coverage == SectionCoverageV1::Complete
            && current.coverage == SectionCoverageV1::Complete
            && !previous.is_empty()
            && !observed.is_empty();
        let same_digest = input.previous.content_hash == current.content_hash;
        let previous_complete =
            input.previous.coverage == SectionCoverageV1::Complete && !previous.is_empty();
        let current_complete =
            current.coverage == SectionCoverageV1::Complete && !observed.is_empty();
        let orders: BTreeSet<_> = previous.keys().chain(observed.keys()).copied().collect();
        let mut differences = Vec::new();
        for order in orders {
            let before = previous.get(&order);
            let after = observed.get(&order);
            // Missing from a partial observation is unknown, not absent.
            if (before.is_none() && !previous_complete) || (after.is_none() && !current_complete) {
                continue;
            }
            if before != after {
                if input.previous.snapshot_ref == current.snapshot_ref {
                    return invalid(Issue::SnapshotIdentityConflict);
                }
                differences.push(SectionPositionDifferenceV1 {
                    section_order: order,
                    previous: before.cloned(),
                    current: after.cloned(),
                });
            }
        }
        Result::Compared {
            previous_snapshot_ref: input.previous.snapshot_ref.clone(),
            current_snapshot_ref: current.snapshot_ref.clone(),
            declared_digest: if same_digest {
                DeclaredDigestComparisonV1::Same
            } else {
                DeclaredDigestComparisonV1::Different
            },
            observation_freshness: freshness,
            section_comparison_complete: complete,
            differences,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::{HtmlSnapshotV1, SectionHtml};

    fn version(html: &str, snapshot_ref: &str, observed_at: u64) -> SourceVersionSnapshotV1 {
        SourceVersionSnapshotV1 {
            source_key: "catalog".into(),
            snapshot_ref: snapshot_ref.into(),
            content_hash: primitives::hash::content_hash_v1(html),
            observed_at_utc_seconds: observed_at,
            format: SourceFormatV1::Html,
            parser_revision: 1,
            coverage: SectionCoverageV1::Complete,
            document: SectionHtml::evaluate(&HtmlSnapshotV1 {
                url: "https://example.test/catalog".into(),
                html: html.into(),
            }),
        }
    }

    fn input() -> SourceVersionComparisonInputV1 {
        SourceVersionComparisonInputV1 {
            previous: version("<h1>Width</h1><p>1600 mm</p>", "old", 10),
            current: SourceComparisonObservationV1::Available {
                version: version("<h1>Width</h1><p>1800 mm</p>", "new", 20),
            },
            as_of_utc_seconds: 30,
            max_age_seconds: 15,
        }
    }

    #[test]
    fn exact_parser_output_has_traceable_differences() {
        let request = input();
        let SourceVersionComparisonResultV1::Compared {
            declared_digest,
            section_comparison_complete,
            differences,
            observation_freshness,
            ..
        } = CompareSourceVersions::evaluate(&request)
        else {
            panic!("expected comparison");
        };
        assert_eq!(declared_digest, DeclaredDigestComparisonV1::Different);
        assert!(section_comparison_complete);
        assert_eq!(observation_freshness, SuppliedObservationFreshnessV1::Fresh);
        assert_eq!(differences.len(), 1);
        assert!(differences[0].previous.is_some());
        assert!(differences[0].current.is_some());
    }

    #[test]
    fn partial_comparison_supports_late_sections_without_inventing_removal() {
        let mut request = input();
        let SourceComparisonObservationV1::Available { version } = &mut request.current else {
            unreachable!();
        };
        request.previous.coverage = SectionCoverageV1::Partial;
        version.coverage = SectionCoverageV1::Partial;
        request.previous.document.sections[0].section_order = 900;
        version.document.sections[0].section_order = 900;
        let mut unseen = request.previous.document.sections[0].clone();
        unseen.section_order = 901;
        request.previous.document.sections.push(unseen);
        let SourceVersionComparisonResultV1::Compared {
            differences,
            section_comparison_complete,
            ..
        } = CompareSourceVersions::evaluate(&request)
        else {
            panic!("expected comparison");
        };
        assert!(!section_comparison_complete);
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].section_order, 900);
        assert!(differences[0].previous.is_some());
        assert!(differences[0].current.is_some());
    }

    #[test]
    fn unavailable_never_becomes_a_deleted_document() {
        let mut request = input();
        request.current = SourceComparisonObservationV1::Unavailable {
            source_key: "catalog".into(),
            observed_at_utc_seconds: 20,
            reason: SourceUnavailableReasonV1::NotFound,
        };
        request.as_of_utc_seconds = 100;
        assert!(matches!(
            CompareSourceVersions::evaluate(&request),
            SourceVersionComparisonResultV1::Unavailable {
                reason: SourceUnavailableReasonV1::NotFound,
                observation_freshness: SuppliedObservationFreshnessV1::Stale,
                ..
            }
        ));
    }

    #[test]
    fn forged_section_or_snapshot_identity_is_invalid() {
        let mut request = input();
        let SourceComparisonObservationV1::Available { version } = &mut request.current else {
            unreachable!();
        };
        version.document.sections[0].content_md = "forged".into();
        assert_eq!(
            CompareSourceVersions::evaluate(&request),
            SourceVersionComparisonResultV1::Invalid {
                issues: vec![SourceComparisonIssueV1::InvalidCurrent]
            }
        );
        let mut request = input();
        let SourceComparisonObservationV1::Available { version } = &mut request.current else {
            unreachable!();
        };
        version.snapshot_ref = request.previous.snapshot_ref.clone();
        assert_eq!(
            CompareSourceVersions::evaluate(&request),
            SourceVersionComparisonResultV1::Invalid {
                issues: vec![SourceComparisonIssueV1::SnapshotIdentityConflict]
            }
        );
    }

    #[test]
    fn partial_sections_and_equal_parsed_content_remain_distinct_from_raw_digest() {
        let mut request = input();
        let SourceComparisonObservationV1::Available { version } = &mut request.current else {
            unreachable!();
        };
        version.document = request.previous.document.clone();
        version.coverage = SectionCoverageV1::Partial;
        assert!(matches!(
            CompareSourceVersions::evaluate(&request),
            SourceVersionComparisonResultV1::Compared {
                declared_digest: DeclaredDigestComparisonV1::Different,
                section_comparison_complete: false,
                differences,
                ..
            } if differences.is_empty()
        ));
    }
}
