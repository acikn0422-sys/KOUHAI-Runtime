#![cfg(unix)]
use kouhai_bridge::core_storage;
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::PathBuf,
};
fn temp() -> PathBuf {
    let p = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("kouhai-b8-bootstrap-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&p).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    p
}
#[test]
fn bootstrap_dry_commit_repeat_backup_restore() {
    let p = temp();
    let target = p.join("core");
    assert_eq!(
        core_storage::init(&target, false).unwrap().status,
        "ready_to_initialize"
    );
    assert!(!target.exists());
    assert_eq!(
        core_storage::init(&target, true).unwrap().status,
        "initialized"
    );
    assert_eq!(core_storage::init(&target, true).unwrap().status, "no_op");
    let db = target.join("memory.sqlite");
    let before = fs::read(&db).unwrap();
    let backup = p.join("backup");
    core_storage::backup(&target, &backup).unwrap();
    core_storage::verify_backup(&backup).unwrap();
    assert_eq!(fs::read(&db).unwrap(), before);
    let restore = p.join("restore");
    core_storage::restore(&backup, &restore).unwrap();
    assert_eq!(core_storage::init(&restore, false).unwrap().status, "no_op");
    assert!(core_storage::restore(&backup, &restore).is_err());
    assert_eq!(
        fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&db).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_dir_all(p).unwrap();
}
#[test]
fn paths_existing_incompatible_and_backup_tamper_rejected() {
    let p = temp();
    let target = p.join("core");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(target.join("keep"), b"existing").unwrap();
    assert!(core_storage::init(&target, true).is_err());
    assert_eq!(fs::read(target.join("keep")).unwrap(), b"existing");
    assert!(core_storage::init(std::path::Path::new("relative"), true).is_err());
    assert!(core_storage::init(&p.join("../escape"), false).is_err());
    let link = p.join("link");
    symlink(&target, &link).unwrap();
    assert!(core_storage::init(&link, true).is_err());
    let valid = p.join("valid");
    core_storage::init(&valid, true).unwrap();
    let backup = p.join("backup");
    core_storage::backup(&valid, &backup).unwrap();
    fs::write(backup.join("core/storage.json"), b"modified").unwrap();
    assert!(core_storage::verify_backup(&backup).is_err());
    fs::remove_dir_all(p).unwrap();
}
