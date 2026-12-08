// Shared typed fixture for the actual owner and Temporal integration test.
fn source_comparison_sample() -> acquisition::source_version_comparison::SourceVersionComparisonInputV1 {
    use acquisition::operations::{HtmlSnapshotV1, PureAcquisitionOperation, SectionHtml};
    use acquisition::source_version_comparison::{
        SectionCoverageV1, SourceComparisonObservationV1, SourceFormatV1,
        SourceVersionComparisonInputV1, SourceVersionSnapshotV1,
    };
    let version = |html: &str, snapshot_ref: &str, observed_at| SourceVersionSnapshotV1 {
        source_key: "catalog".into(),
        snapshot_ref: snapshot_ref.into(),
        content_hash: operation_protocol::owner_content_hash(html.as_bytes()),
        observed_at_utc_seconds: observed_at,
        format: SourceFormatV1::Html,
        parser_revision: 1,
        coverage: SectionCoverageV1::Complete,
        document: SectionHtml::evaluate(&HtmlSnapshotV1 {
            url: "https://example.test/catalog".into(),
            html: html.into(),
        }),
    };
    SourceVersionComparisonInputV1 {
        previous: version("<h1>Width</h1><p>1600 mm</p>", "old", 10),
        current: SourceComparisonObservationV1::Available {
            version: version("<h1>Width</h1><p>1800 mm</p>", "new", 20),
        },
        as_of_utc_seconds: 30,
        max_age_seconds: 15,
    }
}
