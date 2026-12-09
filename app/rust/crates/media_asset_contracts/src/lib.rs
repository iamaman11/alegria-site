//! Shared typed private media identity, independent of publishing and vectors.
use std::fmt;

use operation_protocol::owner_content_hash;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaFailureV1 {
    InvalidInput,
    InputTooLarge,
    InvalidPath,
    IdentityMismatch,
    ContentMismatch,
    StorageUnavailable,
    ReadbackMismatch,
}

impl fmt::Display for MediaFailureV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "media: {:?}", self)
    }
}

impl std::error::Error for MediaFailureV1 {}

use MediaFailureV1 as Failure;

/// The same canonical digest used by the owner protocol.
pub fn media_content_hash(bytes: &[u8]) -> String {
    owner_content_hash(bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaContentV1 {
    Inline {
        bytes: Vec<u8>,
    },
    /// Independently provisioned immutable input, resolved by authenticated
    /// tenant/context/digest under the operator-owned private media inbox.
    /// No client-provided filesystem path or URL.
    Staged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaSourceV1 {
    pub content_hash: String,
    pub byte_length: u64,
    pub content: MediaContentV1,
}

impl MediaSourceV1 {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.content_hash.len() != 64
            || !self
                .content_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.byte_length == 0
            || self.byte_length == u64::MAX
        {
            return Err(Failure::InvalidInput);
        }
        if let MediaContentV1::Inline { bytes } = &self.content {
            if bytes.len() as u64 != self.byte_length
                || owner_content_hash(bytes) != self.content_hash
            {
                return Err(Failure::ContentMismatch);
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaInspectRequestV1 {
    pub source: MediaSourceV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaMaterializeRequestV1 {
    pub source: MediaSourceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaFormatV1 {
    Png,
    Jpeg,
    Gif,
    Webp,
    Avif,
    Pdf,
    Woff,
    Woff2,
    Wave,
    Ogg,
    IsoBaseMedia,
    Unknown,
}

impl MediaFormatV1 {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::Pdf => "pdf",
            Self::Woff => "woff",
            Self::Woff2 => "woff2",
            Self::Wave => "wav",
            Self::Ogg => "ogg",
            Self::IsoBaseMedia => "bmff",
            Self::Unknown => "bin",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaInspectionLevelV1 {
    RasterHeader,
    SignatureOnly,
    Unrecognized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaDimensionsV1 {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaInspectionV1 {
    pub content_hash: String,
    pub byte_length: u64,
    pub format: MediaFormatV1,
    pub level: MediaInspectionLevelV1,
    pub dimensions: Option<MediaDimensionsV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MediaManifestV1 {
    /// Owner-generated private storage locator, not a public URL.
    pub storage_key: String,
    pub inspection: MediaInspectionV1,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_content_identity_is_verified_and_staged_reference_has_no_path() {
        let bytes = b"fixture".to_vec();
        let mut source = MediaSourceV1 {
            content_hash: owner_content_hash(&bytes),
            byte_length: bytes.len() as u64,
            content: MediaContentV1::Inline { bytes },
        };
        source.validate().unwrap();
        source.byte_length += 1;
        assert_eq!(source.validate(), Err(Failure::ContentMismatch));
        source.content = MediaContentV1::Staged;
        source.validate().unwrap();
        source.content_hash = "../other".into();
        assert_eq!(source.validate(), Err(Failure::InvalidInput));
    }
}
