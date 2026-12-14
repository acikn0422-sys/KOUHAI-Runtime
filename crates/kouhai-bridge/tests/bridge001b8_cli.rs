#![cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
fn temp() -> PathBuf {
    let p = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("kouhai-b8-cli-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&p).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    p
}
fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
        .args(args)
        .output()
        .unwrap()
}
fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}
#[test]
fn core_help_default_dry_run_explicit_target_and_redacted_errors() {
    let root = temp();
    let target = root.join("core");
    let help = cli(&["core", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout)
        .unwrap()
        .contains("backup-verify"));
    assert_eq!(cli(&["core", "init", "--commit"]).status.code(), Some(2));
    assert_eq!(
        cli(&[
            "core",
            "init",
            "--target",
            path(&target),
            "--commit",
            "--dry-run"
        ])
        .status
        .code(),
        Some(2)
    );
    assert!(cli(&["core", "init", "--target", path(&target)])
        .status
        .success());
    assert!(!target.exists());
    assert!(
        cli(&["core", "init", "--target", path(&target), "--commit"])
            .status
            .success()
    );
    assert!(cli(&["core", "verify", "--target", path(&target)])
        .status
        .success());
    assert_eq!(
        cli(&["core", "rebuild-index", "--target", path(&target)])
            .status
            .code(),
        Some(2)
    );
    let r = root.join("result.json");
    assert!(cli(&[
        "core",
        "verify",
        "--target",
        path(&target),
        "--report",
        path(&r)
    ])
    .status
    .success());
    let old = fs::read(&r).unwrap();
    assert!(!cli(&[
        "core",
        "verify",
        "--target",
        path(&target),
        "--report",
        path(&r)
    ])
    .status
    .success());
    assert_eq!(fs::read(&r).unwrap(), old);
    fs::remove_dir_all(root).unwrap();
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_bootstrap_is_retryable_and_recover_is_explicit() {
    for point in ["init_marker", "init_database", "init_published"] {
        let root = temp();
        let target = root.join("core");
        let out = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .args(["core", "init", "--target", path(&target), "--commit"])
            .env("KOUHAI_CORE_FAILPOINT", point)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(86));
        if !target.exists() {
            assert!(cli(&["core", "recover", "--target", path(&target)])
                .status
                .success());
        }
        assert!(
            cli(&["core", "init", "--target", path(&target), "--commit"])
                .status
                .success()
        );
        assert!(cli(&["core", "verify", "--target", path(&target)])
            .status
            .success());
        fs::remove_dir_all(root).unwrap();
    }
    let root = temp();
    assert!(
        !cli(&["core", "recover", "--target", path(&root.join("absent"))])
            .status
            .success()
    );
    assert!(!root.join("absent").exists());
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn concurrent_cli_refuses_exclusive_core_lock() {
    use std::os::fd::AsRawFd;
    let root = temp();
    let target = root.join("core");
    assert!(
        cli(&["core", "init", "--target", path(&target), "--commit"])
            .status
            .success()
    );
    let f = fs::File::open(target.join("lock")).unwrap();
    // SAFETY: flock receives a live file descriptor and no pointers.
    assert_eq!(
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert_eq!(
        cli(&["core", "verify", "--target", path(&target)])
            .status
            .code(),
        Some(6)
    );
    drop(f);
    assert!(cli(&["core", "verify", "--target", path(&target)])
        .status
        .success());
    fs::remove_dir_all(root).unwrap();
}
#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_restore_resumes_bound_backup_and_rejects_another() {
    for point in ["restore_copy", "restore_prepared", "restore_published"] {
        let root = temp();
        let target = root.join("core");
        let backup = root.join("backup");
        let other = root.join("other");
        let restored = root.join("restored");
        assert!(
            cli(&["core", "init", "--target", path(&target), "--commit"])
                .status
                .success()
        );
        assert!(cli(&[
            "core",
            "backup",
            "--target",
            path(&target),
            "--output",
            path(&backup)
        ])
        .status
        .success());
        assert!(cli(&[
            "core",
            "backup",
            "--target",
            path(&target),
            "--output",
            path(&other)
        ])
        .status
        .success());
        let out = Command::new(env!("CARGO_BIN_EXE_kouhai-bridge"))
            .args([
                "core",
                "restore",
                "--backup",
                path(&backup),
                "--target",
                path(&restored),
            ])
            .env("KOUHAI_CORE_FAILPOINT", point)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(86));
        assert!(!cli(&[
            "core",
            "restore",
            "--backup",
            path(&other),
            "--target",
            path(&restored)
        ])
        .status
        .success());
        assert!(cli(&[
            "core",
            "restore",
            "--backup",
            path(&backup),
            "--target",
            path(&restored)
        ])
        .status
        .success());
        assert!(cli(&["core", "verify", "--target", path(&restored)])
            .status
            .success());
        assert!(!root.join(".restored.kouhai-restore").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
