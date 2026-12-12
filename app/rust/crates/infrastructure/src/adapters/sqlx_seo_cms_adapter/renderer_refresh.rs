// Read-only detection of unresolved publication journals from the retired
// renderer. Neither startup nor native delivery may silently bypass them.
const RENDER_REFRESH_JOURNAL: &str = ".alegria-pending-render-refresh.json";

#[cfg(unix)]
fn renderer_refresh_journal(public: &ReleasePath) -> Result<ReleasePathBuf, String> {
    Ok(public.parent().ok_or("public static path has no parent")?.join(RENDER_REFRESH_JOURNAL))
}

/// Read-only cutover guard. Never deploy, restore, remove or rewrite a
/// legacy journal on worker startup. Astro site journals are reconciled
/// independently by the native publication owner.
#[cfg(unix)]
pub fn require_no_pending_legacy_publication() -> Result<(), DomainError> {
    let public = ReleasePathBuf::from(std::env::var_os("SEO_STATIC_OUTPUT_DIR")
        .unwrap_or_else(|| "app/rust/dist/static-site".into()));
    require_no_pending_legacy_publication_at(&public)
}

#[cfg(unix)]
fn require_no_pending_legacy_publication_at(public: &ReleasePath) -> Result<(), DomainError> {
    for path in [pending_publication_path(public), renderer_refresh_journal(public)] {
        let path = path.map_err(validation_failure)?;
        match std::fs::symlink_metadata(&path) {
            Ok(_) => return Err(validation_failure(
                "pending legacy publication requires explicit reconciliation; automatic deployment disabled",
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(validation_failure(format!(
                "inspect legacy publication journal: {error}"
            ))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod renderer_refresh_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn legacy_startup_refuses_both_pending_journals_without_modifying_them() {
        let dir = std::env::temp_dir().join(format!(
            "alegria-legacy-publication-cutover-{}", uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&dir).unwrap();
        let public = dir.join("public");
        assert!(require_no_pending_legacy_publication_at(&public).is_ok());
        for path in [
            pending_publication_path(&public).unwrap(),
            renderer_refresh_journal(&public).unwrap(),
        ] {
            std::fs::write(&path, b"unresolved original journal").unwrap();
            assert!(require_no_pending_legacy_publication_at(&public).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"unresolved original journal");
            std::fs::remove_file(&path).unwrap();
        }
        let path = renderer_refresh_journal(&public).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), &path).unwrap();
        assert!(require_no_pending_legacy_publication_at(&public).is_err());
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        std::fs::remove_file(&path).unwrap();
        assert!(require_no_pending_legacy_publication_at(&public).is_ok());
        std::fs::remove_dir(&dir).unwrap();
    }

}
