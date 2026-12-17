//! Only unique exact sections with the same structural context can move.
//! No text similarity or interpretation of meaning enters the comparison.
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FragmentChange {
    Moved { previous: usize, current: usize },
    Changed { position: usize },
    Removed { previous: usize },
    Added { current: usize },
}

fn unique(version: &SourceVersionSnapshotV1) -> BTreeMap<&str, Option<&DocumentSectionV1>> {
    let mut by_hash = BTreeMap::new();
    for section in &version.document.sections {
        by_hash
            .entry(section.content_hash.as_str())
            .and_modify(|v| *v = None)
            .or_insert(Some(section));
    }
    by_hash
}

pub(super) fn classify(
    input: &SourceVersionComparisonInputV1,
    comparison: &SourceVersionComparisonResultV1,
) -> Option<Vec<FragmentChange>> {
    let SourceVersionComparisonResultV1::Compared {
        section_comparison_complete: true,
        observation_freshness: SuppliedObservationFreshnessV1::Fresh,
        differences,
        ..
    } = comparison
    else {
        return None;
    };
    let SourceComparisonObservationV1::Available { version } = &input.current else {
        return None;
    };
    let old = unique(&input.previous);
    let new = unique(version);
    let mut changes = Vec::new();
    let mut moved_from = BTreeSet::new();
    let mut moved_to = BTreeSet::new();
    for d in differences {
        let Some(before) = &d.previous else { continue };
        let key = before.content_hash.as_str();
        let (Some(Some(a)), Some(Some(b))) = (old.get(key), new.get(key)) else {
            continue;
        };
        if a.section_order != b.section_order
            && a.content_md == b.content_md
            && a.heading_path == b.heading_path
            && a.heading_level == b.heading_level
            && a.section_type == b.section_type
        {
            moved_from.insert(a.section_order);
            moved_to.insert(b.section_order);
            changes.push(FragmentChange::Moved {
                previous: a.section_order,
                current: b.section_order,
            });
        }
    }
    for d in differences {
        let i = d.section_order;
        match (
            d.previous.is_some() && !moved_from.contains(&i),
            d.current.is_some() && !moved_to.contains(&i),
        ) {
            (true, true) => changes.push(FragmentChange::Changed { position: i }),
            (true, false) => changes.push(FragmentChange::Removed { previous: i }),
            (false, true) => changes.push(FragmentChange::Added { current: i }),
            _ => (),
        }
    }
    Some(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use FragmentChange::*;
    fn version(text: &str, name: &str) -> SourceVersionSnapshotV1 {
        let parsed = SectionDocument::evaluate(&HtmlOrTextSnapshot {
            format: Format::Html,
            snapshot_ref: name.into(),
            content: text.into(),
        });
        assert!(parsed.complete);
        SourceVersionSnapshotV1 {
            source_key: "spec".into(),
            snapshot_ref: parsed.snapshot_ref,
            content_hash: parsed.content_hash,
            observed_at_utc_seconds: 1,
            format: SourceFormatV1::Html,
            parser_revision: 1,
            coverage: SectionCoverageV1::Complete,
            document: parsed.document,
        }
    }
    fn pair(a: &str, b: &str) -> VersionedSourcePair {
        let previous = version(a, "one");
        let dependencies = previous
            .document
            .sections
            .iter()
            .map(|s| EvidenceLink {
                claim_key: format!("claim-{}", s.section_order),
                snapshot_ref: "one".into(),
                section_order: s.section_order,
                content_hash: s.content_hash.clone(),
            })
            .collect();
        VersionedSourcePair {
            dependencies,
            versions: SourceVersionComparisonInputV1 {
                previous,
                current: SourceComparisonObservationV1::Available {
                    version: version(b, "two"),
                },
                as_of_utc_seconds: 1,
                max_age_seconds: 1,
            },
        }
    }
    #[test]
    fn rearrangement_is_not_a_fact_change_but_deletion_is() {
        let p = pair(
            "<p>Visa</p><p>30 days</p><p>Except E</p>",
            "<p>30 days</p><p>Visa</p>",
        );
        let r = CompareEvidence::evaluate(&p);
        assert!(r.dependencies_valid);
        assert_eq!(r.revisit, BTreeSet::from(["claim-2".into()]));
        assert_eq!(
            r.changes.unwrap(),
            [
                Moved {
                    previous: 0,
                    current: 1
                },
                Moved {
                    previous: 1,
                    current: 0
                },
                Removed { previous: 2 }
            ]
        );
        let r =
            CompareEvidence::evaluate(&pair("<p>30</p><p>EU</p>", "<p>DE</p><p>30</p><p>60</p>"));
        assert_eq!(
            r.changes.unwrap(),
            [
                Moved {
                    previous: 0,
                    current: 1
                },
                Added { current: 0 },
                Removed { previous: 1 },
                Added { current: 2 }
            ]
        );
        assert_eq!(r.revisit, BTreeSet::from(["claim-1".into()]));
    }
    #[test]
    fn repeated_changed_partial_stale_or_recontextualized_sections_never_bypass_review() {
        let r = CompareEvidence::evaluate(&pair(
            "<p>A</p><p>B</p><p>A</p>",
            "<p>B</p><p>A</p><p>A</p>",
        ));
        assert_eq!(r.revisit, BTreeSet::from(["claim-0".into()]));
        let r = CompareEvidence::evaluate(&pair("<h2>D</h2><p>10</p>", "<h2>E</h2><p>10</p>"));
        assert_eq!(r.revisit.len(), 2);
        assert_eq!(
            r.changes.unwrap(),
            [Changed { position: 0 }, Changed { position: 1 }]
        );
        let mut p = pair("<p>A</p><p>B</p>", "<p>B</p><p>A</p>");
        p.versions.as_of_utc_seconds = 5;
        let r = CompareEvidence::evaluate(&p);
        assert!(r.changes.is_none() && r.revisit.len() == 2);
        p.versions.as_of_utc_seconds = 1;
        p.versions.previous.coverage = SectionCoverageV1::Partial;
        let r = CompareEvidence::evaluate(&p);
        assert!(r.changes.is_none() && r.revisit.len() == 2);
    }
}
