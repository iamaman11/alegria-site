//! Parsing of acquired source documents. No Truth decisions or persistence.

pub mod crawl_policy;
pub mod html_sections;
pub mod html_sections_json;
#[cfg(any(unix, windows))]
pub mod media_pdf;
pub mod operation_owner_schema_json;
pub mod operations;
pub mod pdf_parser;
pub mod raw_source_registration;
pub mod source_relevance;
pub mod source_version_comparison;
pub mod trusted_source_transform_v1;
