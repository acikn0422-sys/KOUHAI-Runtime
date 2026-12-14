//! Narrow private spool under /private/tmp; never a production or Git path.
use super::*;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
const NAMES: &[&str] = &[
    "preparation.json",
    "review.json",
    "privacy.json",
    "approval.json",
    "consumed.json",
    "cancelled.json",
    "response.json",
    "outcome.json",
    "claims.json",
    ".result-in-progress",
];
pub fn location(dir: &Path) -> Result<String> {
    let s = dir.to_str().ok_or(Error("INVALID_PRIVATE_DIRECTORY"))?;
    if !s.starts_with("/private/tmp/kouhai-smoke-")
        || dir.parent() != Some(Path::new("/private/tmp"))
    {
        return Err(Error("INVALID_PRIVATE_DIRECTORY"));
    }
    let m = fs::symlink_metadata(dir).map_err(|_| Error("INVALID_PRIVATE_DIRECTORY"))?;
    if !m.is_dir()
        || m.file_type().is_symlink()
        || m.permissions().mode() & 0o777 != 0o700
        || m.uid() != unsafe { libc::geteuid() }
    {
        return Err(Error("INVALID_PRIVATE_DIRECTORY"));
    }
    Ok(s.into())
}
pub fn create(dir: &Path) -> Result<()> {
    if dir.parent() != Some(Path::new("/private/tmp"))
        || !dir
            .to_string_lossy()
            .starts_with("/private/tmp/kouhai-smoke-")
    {
        return Err(Error("INVALID_PRIVATE_DIRECTORY"));
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(|_| Error("PRIVATE_DIRECTORY_EXISTS_OR_UNAVAILABLE"))?;
    location(dir)?;
    Ok(())
}
fn path(dir: &Path, name: &str) -> Result<PathBuf> {
    location(dir)?;
    if !NAMES.contains(&name) {
        return Err(Error("INVALID_PRIVATE_FILENAME"));
    }
    Ok(dir.join(name))
}
pub fn write_new(dir: &Path, name: &str, v: &impl Serialize) -> Result<()> {
    let p = path(dir, name)?;
    let bytes = encoded(v)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(p)
        .map_err(|_| Error("PRIVATE_ARTIFACT_EXISTS_OR_UNAVAILABLE"))?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .and_then(|_| File::open(dir)?.sync_all())
        .map_err(|_| Error("PRIVATE_ARTIFACT_WRITE_FAILED"))
}
/// The execution lock is held across consumption, transport and terminal publication.
/// A crash before the rename leaves only the consumed state visible to inspection.
pub(super) fn publish_result(dir: &Path, name: &str, result: &Value, _guard: &File) -> Result<()> {
    if !matches!(name, "response.json" | "outcome.json") || exists(dir, name)? {
        return Err(Error("PRIVATE_ARTIFACT_EXISTS_OR_UNAVAILABLE"));
    }
    write_new(dir, ".result-in-progress", result)?;
    fs::rename(path(dir, ".result-in-progress")?, path(dir, name)?)
        .and_then(|_| File::open(dir)?.sync_all())
        .map_err(|_| Error("PRIVATE_ARTIFACT_WRITE_FAILED"))
}
pub fn read<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> Result<T> {
    let p = path(dir, name)?;
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(p)
        .map_err(|_| Error("PRIVATE_ARTIFACT_NOT_FOUND"))?;
    let m = f
        .metadata()
        .map_err(|_| Error("PRIVATE_ARTIFACT_UNAVAILABLE"))?;
    if !m.is_file()
        || m.nlink() != 1
        || m.permissions().mode() & 0o777 != 0o600
        || m.uid() != unsafe { libc::geteuid() }
        || m.len() > 16_000_000
    {
        return Err(Error("INVALID_PRIVATE_ARTIFACT"));
    }
    let mut b = vec![];
    f.take(16_000_001)
        .read_to_end(&mut b)
        .map_err(|_| Error("PRIVATE_ARTIFACT_UNAVAILABLE"))?;
    serde_json::from_slice(&b).map_err(|_| Error("INVALID_SCHEMA"))
}
pub fn exists(dir: &Path, name: &str) -> Result<bool> {
    match fs::symlink_metadata(path(dir, name)?) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error("PRIVATE_ARTIFACT_UNAVAILABLE")),
    }
}
pub fn ensure_active(dir: &Path) -> Result<()> {
    if exists(dir, "cancelled.json")? {
        return Err(Error("CANCELLED"));
    }
    if exists(dir, "consumed.json")? {
        return Err(Error("SINGLE_REQUEST_LIMIT"));
    }
    Ok(())
}
pub fn consume(dir: &Path, a: &Approval) -> Result<()> {
    ensure_active(dir)?;
    if a.location != location(dir)? {
        return Err(Error("AUTHORIZATION_MISMATCH"));
    }
    // Atomic create before transport. Even failed/uncertain requests consume approval.
    write_new(
        dir,
        "consumed.json",
        &json!({"approval_id":a.approval_id,"approval_digest":a.approval_digest,"request_digest":a.payload_digest,"execution_state":"EXECUTION_STARTED","outcome_if_interrupted":"EXECUTION_OUTCOME_UNKNOWN","attempts":1}),
    )
}
pub fn exclusive(dir: &Path) -> Result<File> {
    location(dir)?;
    let file = File::open(dir).map_err(|_| Error("INVALID_PRIVATE_DIRECTORY"))?;
    file.try_lock().map_err(|_| Error("PREPARATION_BUSY"))?;
    Ok(file)
}
pub fn cancel(dir: &Path) -> Result<()> {
    let _guard = exclusive(dir)?;
    if !exists(dir, "cancelled.json")? {
        write_new(dir, "cancelled.json", &json!({"cancelled":true}))?;
    }
    Ok(())
}
pub fn forget(dir: &Path) -> Result<()> {
    cancel(dir)?;
    for name in [
        "preparation.json",
        "review.json",
        "privacy.json",
        "approval.json",
        "response.json",
        "outcome.json",
        "claims.json",
        ".result-in-progress",
    ] {
        let p = path(dir, name)?;
        if fs::symlink_metadata(&p).is_ok() {
            fs::remove_file(p).map_err(|_| Error("PRIVATE_ARTIFACT_DELETE_FAILED"))?;
        }
    }
    // Cancellation/consumption tombstones retained. Unlink, not a physical SSD erasure claim.
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| Error("PRIVATE_ARTIFACT_DELETE_FAILED"))
}
