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
pub struct MediaSiteV1 {
    pub tenant_id: String,
    pub site_key: String,
}

impl MediaSiteV1 {
    pub fn valid_for(&self, tenant: &str) -> bool {
        self.tenant_id == tenant
            && (1..=128).contains(&tenant.len())
            && tenant.trim() == tenant
            && !tenant.chars().any(char::is_control)
            && (1..=64).contains(&self.site_key.len())
            && self.site_key.as_bytes()[0].is_ascii_alphanumeric()
            && self.site_key.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
    }

    pub fn context(&self) -> String {
        format!("site|{}", self.site_key)
    }
}

/// Both physical operations use the same explicit site-scoped source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteMediaSourceV2 {
    pub site: MediaSiteV1,
    pub source: MediaSourceV1,
}

impl SiteMediaSourceV2 {
    pub fn validate(&self) -> Result<(), Failure> {
        if !self.site.valid_for(&self.site.tenant_id) {
            return Err(Failure::InvalidInput);
        }
        self.source.validate()
    }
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

impl MediaInspectionV1 {
    /// This validates the owner's reported identity, not the physical file.
    pub fn validate_identity(&self) -> Result<(), Failure> {
        MediaSourceV1 {
            content_hash: self.content_hash.clone(),
            byte_length: self.byte_length,
            content: MediaContentV1::Staged,
        }
        .validate()?;
        match (self.level, self.format, &self.dimensions) {
            (MediaInspectionLevelV1::RasterHeader, format, Some(size))
                if matches!(
                    format,
                    MediaFormatV1::Png
                        | MediaFormatV1::Jpeg
                        | MediaFormatV1::Gif
                        | MediaFormatV1::Webp
                ) && size.width > 0
                    && size.height > 0 =>
            {
                Ok(())
            }
            (MediaInspectionLevelV1::SignatureOnly, format, None)
                if format != MediaFormatV1::Unknown =>
            {
                Ok(())
            }
            (MediaInspectionLevelV1::Unrecognized, MediaFormatV1::Unknown, None) => Ok(()),
            _ => Err(Failure::IdentityMismatch),
        }
    }

    pub fn storage_key(&self, tenant: &str, context: &str) -> String {
        format!(
            "media-assets-v1/{}/{}/{}.{}",
            owner_content_hash(tenant.as_bytes()),
            owner_content_hash(context.as_bytes()),
            self.content_hash,
            self.format.extension()
        )
    }
}

impl MediaManifestV1 {
    /// Same identity rule for all consumers; never accept a caller path.
    /// This is not a substitute for the physical store's byte readback.
    pub fn validate_identity(&self, tenant: &str, context: &str) -> Result<(), Failure> {
        self.inspection.validate_identity()?;
        if self.storage_key != self.inspection.storage_key(tenant, context) {
            return Err(Failure::InvalidPath);
        }
        Ok(())
    }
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
