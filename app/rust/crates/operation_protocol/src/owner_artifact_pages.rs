//! Internal Temporal Activity wire for an immutable, independently admitted
//! artifact. The source owner authorizes every page against server History.
use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const READ_OWNER_ARTIFACT_PAGE_V1: &str = "read_owner_artifact_page_v1";
pub const OWNER_ARTIFACT_PAGE_BYTES: usize = 256 * 1024;
// Leave room in the existing History read budget for base64, Child input,
// result, and event metadata. This does not change any Temporal limit.
pub const OWNER_PAGED_ARTIFACT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ArtifactPageError {
    #[error("stored artifact exceeds the delivery budget")]
    TooLarge,
    #[error("stored artifact pages are incomplete or inconsistent")]
    Incomplete,
}

/// A page belongs to the exact authorized bytes, identified by SHA-256.
/// Page data uses base64 to stay below the per-Activity payload budget.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerArtifactPageV1 {
    index: u32,
    total_bytes: usize,
    sha256: [u8; 32],
    data: String,
}

impl OwnerArtifactPageV1 {
    pub fn new(
        index: u32,
        total_bytes: usize,
        sha256: [u8; 32],
        bytes: &[u8],
    ) -> Result<Self, ArtifactPageError> {
        if Self::page_size(total_bytes, index)? != bytes.len() {
            return Err(ArtifactPageError::Incomplete);
        }
        Ok(Self {
            index,
            total_bytes,
            sha256,
            data: STANDARD.encode(bytes),
        })
    }

    fn page_size(total_bytes: usize, index: u32) -> Result<usize, ArtifactPageError> {
        if total_bytes > OWNER_PAGED_ARTIFACT_BYTES {
            return Err(ArtifactPageError::TooLarge);
        }
        if index as usize >= total_bytes.div_ceil(OWNER_ARTIFACT_PAGE_BYTES) {
            return Err(ArtifactPageError::Incomplete);
        }
        Ok((total_bytes - index as usize * OWNER_ARTIFACT_PAGE_BYTES)
            .min(OWNER_ARTIFACT_PAGE_BYTES))
    }

    pub fn page_count(&self) -> Result<u32, ArtifactPageError> {
        Self::page_size(self.total_bytes, self.index)?;
        Ok(self.total_bytes.div_ceil(OWNER_ARTIFACT_PAGE_BYTES) as u32)
    }
}

#[derive(Default)]
pub struct OwnerArtifactPagesV1 {
    manifest: Option<(usize, [u8; 32])>,
    pages: BTreeMap<u32, Vec<u8>>,
}

impl OwnerArtifactPagesV1 {
    pub fn insert(&mut self, page: OwnerArtifactPageV1) -> Result<(), ArtifactPageError> {
        use ArtifactPageError::Incomplete;
        let size = OwnerArtifactPageV1::page_size(page.total_bytes, page.index)?;
        if page.data.len() != size.div_ceil(3) * 4 {
            return Err(Incomplete);
        }
        let manifest = (page.total_bytes, page.sha256);
        if self.manifest.is_some_and(|existing| existing != manifest) {
            return Err(Incomplete);
        }
        let bytes = STANDARD.decode(page.data).map_err(|_| Incomplete)?;
        if bytes.len() != size {
            return Err(Incomplete);
        }
        if let Some(previous) = self.pages.get(&page.index) {
            return if previous == &bytes {
                Ok(())
            } else {
                Err(Incomplete)
            };
        }
        self.manifest = Some(manifest);
        self.pages.insert(page.index, bytes);
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>, ArtifactPageError> {
        use ArtifactPageError::Incomplete;
        let (size, sha256) = self.manifest.ok_or(Incomplete)?;
        if self.pages.len() != size.div_ceil(OWNER_ARTIFACT_PAGE_BYTES) {
            return Err(Incomplete);
        }
        let mut bytes = Vec::with_capacity(size);
        for page in self.pages.into_values() {
            bytes.extend_from_slice(&page);
        }
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != sha256 {
            return Err(Incomplete);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_pages_accept_reordering_and_retries_and_refuse_missing_mixed_or_modified_bytes() {
        assert!(matches!(
            OwnerArtifactPageV1::new(0, OWNER_PAGED_ARTIFACT_BYTES + 1, [0; 32], &[]),
            Err(ArtifactPageError::TooLarge)
        ));
        let bytes = vec![42; OWNER_ARTIFACT_PAGE_BYTES + 1];
        let sha256 = Sha256::digest(&bytes).into();
        let first =
            OwnerArtifactPageV1::new(0, bytes.len(), sha256, &bytes[..OWNER_ARTIFACT_PAGE_BYTES])
                .unwrap();
        let last = OwnerArtifactPageV1::new(1, bytes.len(), sha256, &[42]).unwrap();
        let mut pages = OwnerArtifactPagesV1::default();
        pages.insert(last.clone()).unwrap();
        pages.insert(last).unwrap();
        pages.insert(first.clone()).unwrap();
        assert_eq!(pages.finish().unwrap(), bytes);

        let mut pages = OwnerArtifactPagesV1::default();
        pages.insert(first.clone()).unwrap();
        assert_eq!(pages.finish(), Err(ArtifactPageError::Incomplete));
        let mut pages = OwnerArtifactPagesV1::default();
        pages.insert(first).unwrap();
        let mixed = OwnerArtifactPageV1::new(1, bytes.len(), [0; 32], &[42]).unwrap();
        assert_eq!(pages.insert(mixed), Err(ArtifactPageError::Incomplete));
        let changed = OwnerArtifactPageV1::new(1, bytes.len(), sha256, &[11]).unwrap();
        pages.insert(changed).unwrap();
        assert_eq!(pages.finish(), Err(ArtifactPageError::Incomplete));
    }
}
