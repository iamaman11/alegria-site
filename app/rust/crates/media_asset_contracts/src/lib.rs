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

fn run_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
        && value != "00000000-0000-0000-0000-000000000000"
}

/// A reference to independently confirmed materialization, not a file path
/// or a caller-declared MIME/size. The owner resolves the saved result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaterializedMediaRefV1 {
    pub run_id: String,
    pub dispatch_key: String,
}

impl MaterializedMediaRefV1 {
    pub fn valid(&self) -> bool {
        run_id(&self.run_id)
            && self.dispatch_key.len() == 64
            && self
                .dispatch_key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaterializedMediaV1 {
    pub reference: MaterializedMediaRefV1,
    pub manifest: MediaManifestV1,
}

/// Explicit, independently reproducible image encoding settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ImageRenditionFormatV1 {
    WebpLossless,
    Jpeg { quality: u8 },
}

impl ImageRenditionFormatV1 {
    pub fn format(self) -> MediaFormatV1 {
        match self {
            Self::WebpLossless => MediaFormatV1::Webp,
            Self::Jpeg { .. } => MediaFormatV1::Jpeg,
        }
    }

    pub fn valid(self) -> bool {
        match self {
            Self::WebpLossless => true,
            Self::Jpeg { quality } => (1..=100).contains(&quality),
        }
    }
}

/// The source is an independently materialized, site-scoped object.
/// Width and height are bounding dimensions, not stretching instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageRenditionRequestV1 {
    pub site: MediaSiteV1,
    pub original: MediaManifestV1,
    pub max_width: u32,
    pub max_height: u32,
    pub format: ImageRenditionFormatV1,
}

impl ImageRenditionRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.site.valid_for(tenant)
            || !(1..=4096).contains(&self.max_width)
            || !(1..=4096).contains(&self.max_height)
            || !self.format.valid()
        {
            return Err(Failure::InvalidInput);
        }
        self.original
            .validate_identity(tenant, &self.site.context())
    }
}

/// Both exact byte identities are retained; a rendition is not a claim that
/// the byte count has decreased or the catalogue rights have been approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageRenditionV1 {
    pub request: ImageRenditionRequestV1,
    pub oriented_original: MediaDimensionsV1,
    pub rendition: MediaManifestV1,
}

impl ImageRenditionV1 {
    pub fn validate_identity(&self, tenant: &str) -> Result<(), Failure> {
        self.request.validate(tenant)?;
        let original = self
            .request
            .original
            .inspection
            .dimensions
            .as_ref()
            .ok_or(Failure::IdentityMismatch)?;
        let size = self
            .rendition
            .inspection
            .dimensions
            .as_ref()
            .ok_or(Failure::IdentityMismatch)?;
        let oriented = &self.oriented_original;
        if !((oriented.width == original.width && oriented.height == original.height)
            || (oriented.width == original.height && oriented.height == original.width))
            || self.rendition.inspection.format != self.request.format.format()
            || size.width > self.request.max_width.min(oriented.width)
            || size.height > self.request.max_height.min(oriented.height)
        {
            return Err(Failure::IdentityMismatch);
        }
        self.rendition
            .validate_identity(tenant, &self.request.site.context())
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
