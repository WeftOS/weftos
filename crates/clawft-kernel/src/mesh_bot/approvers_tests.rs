//! Where the owner's approver keys live and how they are read. Every path is
//! a temp dir; nothing here reads or writes the real home.

use std::path::Path;

use clawft_types::mesh_bot::ApproverSet;

use super::approvers::{
    APPROVERS_DIR, APPROVERS_DIR_ENV, APPROVERS_FILE, ApproversFile, approvers_dir,
    install_approvers, legacy_location_notice, load_approvers_at,
};
use super::tests::owner_key;

fn owner_set() -> ApproverSet {
    ApproverSet::from_keys(&[(owner_key().verifying_key().to_bytes(), "owner")])
}

fn other_set() -> ApproverSet {
    ApproverSet::from_keys(&[(ed25519_dalek::SigningKey::from_bytes(&[9; 32]).verifying_key().to_bytes(), "other")])
}

fn put(dir: &Path, set: &ApproverSet) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(APPROVERS_FILE), serde_json::to_vec(set).unwrap()).unwrap();
}

/// A private approvers dir (0700) the loader accepts.
#[cfg(unix)]
fn private_dir(root: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let d = root.join("owner-only");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    d
}

#[cfg(not(unix))]
fn private_dir(root: &Path) -> std::path::PathBuf {
    let d = root.join("owner-only");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn secure(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[test]
fn the_dir_is_the_env_override_else_under_the_weftos_home() {
    let home = Path::new("/h");
    assert_eq!(
        approvers_dir(Some("/over/ride"), Some(home)).unwrap(),
        Path::new("/over/ride")
    );
    assert_eq!(
        approvers_dir(None, Some(home)).unwrap(),
        Path::new("/h/.weftos").join(APPROVERS_DIR)
    );
    // Blank is unset.
    assert_eq!(
        approvers_dir(Some("  "), Some(home)).unwrap(),
        Path::new("/h/.weftos").join(APPROVERS_DIR)
    );
    assert!(approvers_dir(None, None).is_none());
    assert_eq!(APPROVERS_DIR_ENV, "WEFTOS_APPROVERS_DIR");
}

#[test]
fn approvers_are_read_from_the_new_location() {
    let t = tempfile::tempdir().unwrap();
    let new = private_dir(t.path());
    put(&new, &owner_set());
    secure(&new.join(APPROVERS_FILE));
    let runtime = t.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    assert_eq!(
        load_approvers_at(Some(&new), &runtime),
        ApproversFile::Set(std::sync::Arc::new(owner_set()))
    );
}

#[test]
fn the_new_location_wins_over_a_stale_old_file() {
    let t = tempfile::tempdir().unwrap();
    let new = private_dir(t.path());
    put(&new, &owner_set());
    secure(&new.join(APPROVERS_FILE));
    let runtime = t.path().join("runtime");
    put(&runtime, &other_set());
    assert_eq!(
        load_approvers_at(Some(&new), &runtime),
        ApproversFile::Set(std::sync::Arc::new(owner_set())),
        "a file left in the runtime dir must not replace or merge into the owner's set"
    );
}

#[test]
fn an_old_location_file_is_never_trusted_silently() {
    let t = tempfile::tempdir().unwrap();
    let new = private_dir(t.path());
    let runtime = t.path().join("runtime");
    put(&runtime, &owner_set());
    let loaded = load_approvers_at(Some(&new), &runtime);
    // Still read (the migration fallback), but flagged as the old location so
    // the caller must say so; it is not a plain `Set`.
    let ApproversFile::Legacy { set, path } = loaded else {
        panic!("expected the legacy variant, got {loaded:?}");
    };
    assert_eq!(*set, owner_set());
    assert_eq!(path, runtime.join(APPROVERS_FILE));
    let notice = legacy_location_notice(&path, &new);
    assert!(notice.contains("runtime directory"), "{notice}");
    assert!(notice.contains(&new.join(APPROVERS_FILE).display().to_string()), "{notice}");
    assert!(notice.contains("move it"), "{notice}");
    // The old file is left in place: nothing deletes it for the owner.
    assert!(path.exists());
}

#[test]
fn absent_everywhere_stays_absent_and_a_corrupt_file_fails_closed() {
    let t = tempfile::tempdir().unwrap();
    let new = private_dir(t.path());
    let runtime = t.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    assert_eq!(load_approvers_at(Some(&new), &runtime), ApproversFile::Absent);
    assert_eq!(load_approvers_at(None, &runtime), ApproversFile::Absent);

    for bad in [&b"{}"[..], b"not json", b"{\"approvers\":{\"bad\":{\"pubkey\":\"00\"}}}"] {
        std::fs::write(new.join(APPROVERS_FILE), bad).unwrap();
        secure(&new.join(APPROVERS_FILE));
        assert!(
            matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Unusable(_)),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
    // A corrupt new file is not rescued by a good old one.
    put(&runtime, &owner_set());
    assert!(matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Unusable(_)));
}

#[cfg(unix)]
#[test]
fn a_new_file_others_can_write_or_a_symlink_is_unusable() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let new = private_dir(t.path());
    put(&new, &owner_set());
    let file = new.join(APPROVERS_FILE);
    let runtime = t.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Unusable(_)));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Set(_)));

    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Unusable(_)));
    std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o700)).unwrap();

    let real = t.path().join("elsewhere.json");
    std::fs::rename(&file, &real).unwrap();
    std::os::unix::fs::symlink(&real, &file).unwrap();
    assert!(matches!(load_approvers_at(Some(&new), &runtime), ApproversFile::Unusable(_)));
}

#[cfg(unix)]
#[test]
fn the_installed_file_is_0600_in_a_0700_dir_and_loads() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("fresh").join("approvers");
    let path = install_approvers(&dir, &owner_set()).unwrap();
    assert_eq!(path, dir.join(APPROVERS_FILE));
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir), 0o700);
    let runtime = t.path().join("runtime");
    assert_eq!(
        load_approvers_at(Some(&dir), &runtime),
        ApproversFile::Set(std::sync::Arc::new(owner_set()))
    );
}

#[cfg(unix)]
#[test]
fn installing_tightens_a_loose_dir_and_merges_with_existing_keys() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("approvers");
    install_approvers(&dir, &owner_set()).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    install_approvers(&dir, &other_set()).unwrap();
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    let ApproversFile::Set(set) = load_approvers_at(Some(&dir), &t.path().join("rt")) else {
        panic!("expected a set");
    };
    assert_eq!(set.approvers.len(), 2, "{set:?}");
    // No temp file is left behind.
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from(APPROVERS_FILE)]);
}

#[test]
fn installing_refuses_to_overwrite_a_corrupt_file() {
    let t = tempfile::tempdir().unwrap();
    let dir = private_dir(t.path());
    std::fs::write(dir.join(APPROVERS_FILE), b"garbage").unwrap();
    secure(&dir.join(APPROVERS_FILE));
    assert!(install_approvers(&dir, &owner_set()).is_err());
    assert_eq!(std::fs::read(dir.join(APPROVERS_FILE)).unwrap(), b"garbage");
}
