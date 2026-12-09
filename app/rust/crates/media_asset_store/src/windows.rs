//! Native read-only access to the already provisioned private media root.
//! The installer owns its Windows ACLs. Reject reparse points, pin every
//! opened ancestor against rename/deletion and keep the final file handle
//! exclusive against writes/deletion while the common reader hashes it.
use std::fs::{File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, Prefix};

use crate::{media_content_hash, MediaFailureV1 as Failure};

const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

fn valid_root(root: &Path) -> bool {
    let mut components = root.components();
    matches!(
        components.next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    ) && matches!(components.next(), Some(Component::RootDir))
        && components.all(|component| matches!(component, Component::Normal(_)))
}

fn open_directory(path: &Path) -> Result<File, Failure> {
    let file = OpenOptions::new()
        .read(true)
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|_| Failure::StorageUnavailable)?;
    let metadata = file.metadata().map_err(|_| Failure::StorageUnavailable)?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Failure::InvalidPath);
    }
    Ok(file)
}

pub(super) fn open_scoped_file(
    root: &Path,
    namespace: &str,
    tenant: &str,
    context: &str,
    filename: &str,
    expected_size: u64,
) -> Result<File, Failure> {
    if !valid_root(root)
        || tenant.is_empty()
        || context.is_empty()
        || !matches!(namespace, "media-assets-v1" | "media-inbox-v1")
        || filename.contains(['/', '\\', ':'])
        || filename.is_empty()
        || filename == "."
        || filename == ".."
    {
        return Err(Failure::InvalidPath);
    }
    // Open from the drive root downward. The final component of every
    // open is inspected without following a junction or symbolic link.
    let mut ancestors: Vec<_> = root.ancestors().collect();
    ancestors.reverse();
    let mut pins = Vec::with_capacity(ancestors.len() + 3);
    for ancestor in ancestors {
        pins.push(open_directory(ancestor)?);
    }
    let namespace = root.join(namespace);
    let tenant_dir = namespace.join(media_content_hash(tenant.as_bytes()));
    let context_dir = tenant_dir.join(media_content_hash(context.as_bytes()));
    for directory in [&namespace, &tenant_dir, &context_dir] {
        pins.push(open_directory(directory)?);
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(context_dir.join(filename))
        .map_err(|_| Failure::StorageUnavailable)?;
    let metadata = file.metadata().map_err(|_| Failure::StorageUnavailable)?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(Failure::InvalidPath);
    }
    if metadata.len() != expected_size {
        return Err(Failure::ContentMismatch);
    }
    // The verified final handle, not a reopened path, is used for hashing.
    // The installer must keep write access restricted to the media owner.
    drop(pins);
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_addressed_media, MediaContentV1, MediaFormatV1, MediaSourceV1};
    use std::fs;

    #[test]
    fn native_windows_exact_read_and_scope() {
        let root = std::env::temp_dir().join(format!("media-read-{}", uuid::Uuid::new_v4()));
        let context = "topic|catalog|tables";
        let bytes = b"%PDF-1.7";
        let source = MediaSourceV1 {
            content_hash: media_content_hash(bytes),
            byte_length: bytes.len() as u64,
            content: MediaContentV1::Staged,
        };
        let directory = root
            .join("media-assets-v1")
            .join(media_content_hash(b"tenant"))
            .join(media_content_hash(context.as_bytes()));
        fs::create_dir_all(&directory).unwrap();
        let name = format!("{}.pdf", source.content_hash);
        let path = directory.join(&name);
        fs::write(&path, bytes).unwrap();
        let (actual, inspection) = read_addressed_media(
            &root,
            "tenant",
            context,
            &source,
            MediaFormatV1::Pdf,
            bytes.len(),
        )
        .unwrap();
        assert_eq!(actual, bytes);
        assert_eq!(inspection.content_hash, source.content_hash);
        let held = open_scoped_file(
            &root,
            "media-assets-v1",
            "tenant",
            context,
            &name,
            source.byte_length,
        )
        .unwrap();
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        drop(held);
        assert!(read_addressed_media(
            &root,
            "foreign",
            context,
            &source,
            MediaFormatV1::Pdf,
            bytes.len(),
        )
        .is_err());
        assert!(!valid_root(&root.join("..")));
        assert!(!valid_root(Path::new(r"\\server\share")));
        fs::write(&path, b"%PDF-1.8").unwrap();
        assert!(read_addressed_media(
            &root,
            "tenant",
            context,
            &source,
            MediaFormatV1::Pdf,
            bytes.len(),
        )
        .is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
