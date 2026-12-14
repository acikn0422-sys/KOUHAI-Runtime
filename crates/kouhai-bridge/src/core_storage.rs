//! Private single-Core filesystem, bootstrap and consistent backup/restore.
//! Evidence and semantic memory share memory.sqlite; Canon remains user-owned.
use crate::archive_fs::{Dir, StoreLock};
use crate::{sha256, Error, Result};
use kouhai_core::Store;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

pub const STORAGE_VERSION: &str = "kouhai.core.storage.v1";
const LIMIT: usize = 256 * 1024 * 1024;
const DB_LIMIT: usize = 1024 * 1024 * 1024;
const DIRS: &[&str] = &["canon", "archive", "manifests", "journal"];
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    storage_version: String,
    core_id: String,
    schema_version: u32,
}
#[derive(Serialize)]
pub struct StorageReport {
    pub status: String,
    pub storage_version: String,
    pub schema_version: u32,
}
pub(crate) fn map_core<T>(result: kouhai_core::Result<T>) -> Result<T> {
    result.map_err(|e| match e {
        kouhai_core::Error::Conflict => Error("core_identity_conflict"),
        kouhai_core::Error::UnsupportedSchema => Error("core_incompatible_schema"),
        kouhai_core::Error::Invalid(code) => Error(code),
        _ => Error("core_database_validation_failed"),
    })
}
fn io<T>(result: std::io::Result<T>) -> Result<T> {
    result.map_err(|_| Error("core_io_failed"))
}
fn json<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(v).map_err(|_| Error("serialization_failed"))
}
pub(crate) fn fault(point: &str) {
    #[cfg(feature = "fault-injection")]
    if std::env::var("KOUHAI_CORE_FAILPOINT").ok().as_deref() == Some(point) {
        std::process::exit(86);
    }
    #[cfg(not(feature = "fault-injection"))]
    let _ = point;
}
/// Nonmutating preflight. Never resolve a symlink or derive a target from CWD.
pub fn validate_target(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path == Path::new("/")
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(Error("core_absolute_target_required"));
    }
    let mut prefix = PathBuf::from("/");
    let components: Vec<_> = path
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    for (i, c) in components.iter().enumerate() {
        prefix.push(c.as_os_str());
        match fs::symlink_metadata(&prefix) {
            Ok(meta) => {
                // SAFETY: geteuid takes no pointer arguments.
                let uid = unsafe { libc::geteuid() };
                if !meta.is_dir()
                    || meta.file_type().is_symlink()
                    || (meta.uid() != 0 && meta.uid() != uid)
                    || (i + 1 < components.len()
                        && meta.mode() & 0o022 != 0
                        && meta.mode() & 0o1000 == 0)
                {
                    return Err(Error("core_unsafe_target_path"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && i + 1 == components.len() => {}
            Err(_) => return Err(Error("core_target_parent_unavailable")),
        }
    }
    Ok(())
}
fn marker(root: &Dir) -> Result<Marker> {
    let m: Marker = serde_json::from_slice(&root.read("storage.json", 4096)?)
        .map_err(|_| Error("core_invalid_storage_manifest"))?;
    if m.storage_version != STORAGE_VERSION
        || m.schema_version != 2
        || uuid::Uuid::parse_str(&m.core_id).is_err()
    {
        return Err(Error("core_incompatible_storage"));
    }
    Ok(m)
}
fn known_entries(root: &Dir) -> Result<()> {
    for name in root.names()? {
        if ![
            "storage.json",
            "lock",
            "memory.sqlite",
            "memory.sqlite-journal",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
            "canon",
            "archive",
            "manifests",
            "journal",
        ]
        .contains(&name.as_str())
        {
            return Err(Error("core_unexpected_entry"));
        }
    }
    Ok(())
}
pub(crate) struct CoreRoot {
    pub root: Dir,
    pub archive: Dir,
    pub journal: Dir,
    pub manifests: Dir,
    pub store: Store,
    _lock: StoreLock,
}
impl CoreRoot {
    pub fn open(path: &Path, write: bool) -> Result<Self> {
        Self::open_mode(path, write, false)
    }
    /// Strict nonmutating retrieval. WAL is refused before SQLite can create SHM.
    pub fn open_retrieval(path: &Path) -> Result<Self> {
        Self::open_mode(path, false, true)
    }
    fn open_mode(path: &Path, write: bool, retrieval: bool) -> Result<Self> {
        validate_target(path)?;
        let root = Dir::root(path, false)?;
        known_entries(&root)?;
        let lock = root.lock()?;
        marker(&root)?;
        if retrieval {
            use std::io::Read;
            for name in [
                "memory.sqlite-wal",
                "memory.sqlite-shm",
                "memory.sqlite-journal",
            ] {
                if root.exists(name)? {
                    return Err(Error("retrieval_wal_or_recovery_state"));
                }
            }
            let mut header = [0; 20];
            io(root.open("memory.sqlite", false)?.read_exact(&mut header))?;
            if header[18] != 1 || header[19] != 1 {
                return Err(Error("retrieval_wal_or_recovery_state"));
            }
        }
        let size = io(root.open("memory.sqlite", false)?.metadata())?.len();
        if size > DB_LIMIT as u64 {
            return Err(Error("core_database_too_large"));
        }
        for name in [
            "memory.sqlite-journal",
            "memory.sqlite-wal",
            "memory.sqlite-shm",
        ] {
            if root.exists(name)? {
                let file = root.open(name, false)?;
                if !write && name == "memory.sqlite-journal" && io(file.metadata())?.len() > 0 {
                    return Err(Error("core_recovery_required"));
                }
            }
        }
        let archive = root.sub("archive", false)?;
        let journal = root.sub("journal", false)?;
        let manifests = root.sub("manifests", false)?;
        root.sub("canon", false)?;
        let store = if write {
            map_core(Store::open_existing(root.path.join("memory.sqlite")))?
        } else {
            map_core(Store::open_read_only(root.path.join("memory.sqlite")))?
        };
        if write {
            map_core(store.set_storage_capacity(DB_LIMIT as u64))?;
        }
        if retrieval {
            map_core(store.begin_retrieval_snapshot())?;
            if !map_core(store.pending_evidence())?.is_empty() || !journal.names()?.is_empty() {
                return Err(Error("core_recovery_required"));
            }
        }
        Ok(Self {
            root,
            archive,
            journal,
            manifests,
            store,
            _lock: lock,
        })
    }
}
fn report(status: &str) -> StorageReport {
    StorageReport {
        status: status.into(),
        storage_version: STORAGE_VERSION.into(),
        schema_version: 2,
    }
}
/// Creates an empty Core in a recoverable sibling, then publishes the whole directory.
pub fn init(target: &Path, commit: bool) -> Result<StorageReport> {
    validate_target(target)?;
    let _operation = if commit {
        Some(Dir::operation_lock(target)?)
    } else {
        None
    };
    if target.exists() {
        let core = CoreRoot::open(target, false)?;
        crate::core_import::verify_open(&core)?;
        return Ok(report("no_op"));
    }
    if !commit {
        return Ok(report("ready_to_initialize"));
    }
    let parent = target
        .parent()
        .ok_or(Error("core_absolute_target_required"))?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Error("core_unsafe_target_path"))?;
    let staging_path = parent.join(format!(".{name}.kouhai-bootstrap"));
    if staging_path.exists() {
        let stage = Dir::root(&staging_path, false)?;
        // A crash before the first write contains no user data. Never remove nonempty roots.
        if stage.names()?.is_empty() {
            drop(stage);
            io(fs::remove_dir(&staging_path))?;
        }
    }
    let exists = staging_path.exists();
    let stage = Dir::root(&staging_path, !exists)?;
    if !exists {
        stage.write_new(
            "storage.json",
            &json(&Marker {
                storage_version: STORAGE_VERSION.into(),
                core_id: uuid::Uuid::new_v4().to_string(),
                schema_version: 2,
            })?,
        )?;
    }
    marker(&stage)?;
    known_entries(&stage)?;
    if !stage.exists("lock")? {
        stage.write_new("lock", b"")?;
    }
    let lock = stage.lock()?;
    fault("init_marker");
    for name in DIRS {
        stage.sub(name, !stage.exists(name)?)?;
    }
    if !stage.exists("memory.sqlite")? {
        stage.write_new("memory.sqlite", b"")?;
    } else {
        drop(stage.open("memory.sqlite", false)?);
    }
    let store = map_core(Store::open(stage.path.join("memory.sqlite")))?;
    map_core(store.set_storage_capacity(DB_LIMIT as u64))?;
    map_core(store.verify())?;
    drop(store);
    io(stage.open("memory.sqlite", false)?.sync_all())?;
    stage.sync()?;
    fault("init_database");
    if target.exists() {
        return Err(Error("core_destination_exists"));
    }
    Dir::publish_directory(&staging_path, target)?;
    io(io(fs::File::open(parent))?.sync_all())?;
    drop(lock);
    fault("init_published");
    Ok(report("initialized"))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileDigest {
    pub sha256: String,
    pub bytes: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    pub format: String,
    pub backup_id: String,
    pub created_at: String,
    pub storage_version: String,
    pub schema_version: u32,
    pub files: BTreeMap<String, FileDigest>,
    pub integrity: String,
}
fn copy_file(from: &Dir, to: &Dir, name: &str, limit: usize) -> Result<FileDigest> {
    let bytes = from.read(name, limit)?;
    to.write_new(name, &bytes)?;
    Ok(FileDigest {
        sha256: sha256(&bytes),
        bytes: bytes.len() as u64,
    })
}
fn copy_contents(
    from: &Dir,
    to: &Dir,
    database_snapshot: bool,
    store: Option<&Store>,
) -> Result<BTreeMap<String, FileDigest>> {
    let mut files = BTreeMap::new();
    files.insert(
        "storage.json".into(),
        copy_file(from, to, "storage.json", 4096)?,
    );
    to.write_new("lock", b"")?;
    files.insert(
        "lock".into(),
        FileDigest {
            sha256: sha256(b""),
            bytes: 0,
        },
    );
    if database_snapshot {
        map_core(
            store
                .ok_or(Error("core_snapshot_missing_store"))?
                .snapshot_to(to.path.join("memory.sqlite")),
        )?;
        // Snapshot reserves a private file; enforce the same invariant here.
        use std::os::unix::fs::PermissionsExt;
        io(fs::set_permissions(
            to.path.join("memory.sqlite"),
            fs::Permissions::from_mode(0o600),
        ))?;
        let bytes = to.read("memory.sqlite", DB_LIMIT)?;
        files.insert(
            "memory.sqlite".into(),
            FileDigest {
                sha256: sha256(&bytes),
                bytes: bytes.len() as u64,
            },
        );
        io(to.open("memory.sqlite", false)?.sync_all())?;
    } else {
        files.insert(
            "memory.sqlite".into(),
            copy_file(from, to, "memory.sqlite", DB_LIMIT)?,
        );
    }
    for name in DIRS {
        let src = from.sub(name, false)?;
        let dst = to.sub(name, true)?;
        for entry in src.names()? {
            files.insert(
                format!("{name}/{entry}"),
                copy_file(&src, &dst, &entry, LIMIT)?,
            );
        }
    }
    to.sync()?;
    Ok(files)
}
/// Snapshot is created under the Core's exclusive lock; no raw live DB copying.
pub fn backup(target: &Path, output: &Path) -> Result<BackupManifest> {
    validate_target(output)?;
    if output.starts_with(target) || target.starts_with(output) {
        return Err(Error("core_backup_must_be_independent"));
    }
    let core = CoreRoot::open(target, false)?;
    crate::core_import::verify_open(&core)?;
    // Full archive, mapping, FTS and finalized journals are verified under the same lock.
    if !core.journal.names()?.is_empty() {
        return Err(Error("core_recovery_required"));
    }
    let dest = Dir::root(output, true)?;
    let data = dest.sub("core", true)?;
    let files = copy_contents(&core.root, &data, true, Some(&core.store))?;
    map_core(Store::open_read_only(data.path.join("memory.sqlite")))?
        .verify()
        .map_err(|_| Error("core_backup_integrity_failed"))?;
    let manifest = BackupManifest {
        format: "kouhai.core.backup.v1".into(),
        backup_id: uuid::Uuid::new_v4().to_string(),
        created_at: crate::importer::report::now().to_string(),
        storage_version: STORAGE_VERSION.into(),
        schema_version: 2,
        files,
        integrity: "database_and_file_digests_verified_restore_test_required".into(),
    };
    dest.write_new("backup.json", &json(&manifest)?)?;
    verify_backup(output)?;
    Ok(manifest)
}
fn verify_backup_locked(root: &Dir, core: &CoreRoot) -> Result<BackupManifest> {
    if root.names()? != vec!["backup.json".to_string(), "core".to_string()] {
        return Err(Error("core_backup_incomplete"));
    }
    let m: BackupManifest = serde_json::from_slice(&root.read("backup.json", 8 * 1024 * 1024)?)
        .map_err(|_| Error("core_invalid_backup"))?;
    if m.format != "kouhai.core.backup.v1"
        || m.storage_version != STORAGE_VERSION
        || m.schema_version != 2
        || uuid::Uuid::parse_str(&m.backup_id).is_err()
    {
        return Err(Error("core_backup_incompatible"));
    }
    let actual = inventory(&core.root)?;
    if json(&actual)? != json(&m.files)? {
        return Err(Error("core_backup_digest_mismatch"));
    }
    crate::core_import::verify_open(core)?;
    Ok(m)
}
fn inventory(data: &Dir) -> Result<BTreeMap<String, FileDigest>> {
    known_entries(data)?;
    marker(data)?;
    let mut actual = BTreeMap::new();
    for name in data.names()? {
        if DIRS.contains(&name.as_str()) {
            let dir = data.sub(&name, false)?;
            for entry in dir.names()? {
                let bytes = dir.read(&entry, LIMIT)?;
                actual.insert(
                    format!("{name}/{entry}"),
                    FileDigest {
                        sha256: sha256(&bytes),
                        bytes: bytes.len() as u64,
                    },
                );
            }
        } else {
            let bytes = data.read(&name, DB_LIMIT)?;
            actual.insert(
                name,
                FileDigest {
                    sha256: sha256(&bytes),
                    bytes: bytes.len() as u64,
                },
            );
        }
    }
    Ok(actual)
}
pub fn verify_backup(path: &Path) -> Result<BackupManifest> {
    validate_target(path)?;
    let root = Dir::root(path, false)?;
    let core = CoreRoot::open(&root.path.join("core"), false)?;
    verify_backup_locked(&root, &core)
}
fn restore_file(
    from: &Dir,
    to: &Dir,
    name: &str,
    expected: &FileDigest,
    limit: usize,
) -> Result<()> {
    let bytes = from.read(name, limit)?;
    if bytes.len() as u64 != expected.bytes || sha256(&bytes) != expected.sha256 {
        return Err(Error("core_backup_changed"));
    }
    if to.exists(name)? {
        let existing = to.read(name, limit)?;
        if existing == bytes {
            return Ok(());
        }
        // Only an owned, descriptor-bound staging file is replaced, never a target Core.
        to.remove(name)?;
    }
    to.write_new(name, &bytes)
}
fn cleanup_restore(stage: Dir, lock: StoreLock) -> Result<()> {
    stage.remove("restore.json")?;
    stage.remove("lock")?;
    let path = stage.path.clone();
    drop(lock);
    drop(stage);
    io(fs::remove_dir(&path))?;
    io(io(fs::File::open(
        path.parent().ok_or(Error("core_unsafe_target_path"))?,
    ))?
    .sync_all())
}
/// Restore is bound to one immutable backup and a new target. Interrupted copies
/// resume only inside the owned sibling staging directory, never overwrite a Core.
pub fn restore(backup_path: &Path, target: &Path) -> Result<StorageReport> {
    validate_target(target)?;
    validate_target(backup_path)?;
    let _operation = Dir::operation_lock(target)?;
    if target.starts_with(backup_path) || backup_path.starts_with(target) {
        return Err(Error("core_backup_must_be_independent"));
    }
    let backup = Dir::root(backup_path, false)?;
    let source = CoreRoot::open(&backup.path.join("core"), false)?;
    let manifest = verify_backup_locked(&backup, &source)?;
    let parent = target
        .parent()
        .ok_or(Error("core_absolute_target_required"))?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Error("core_unsafe_target_path"))?;
    let staging_path = parent.join(format!(".{name}.kouhai-restore"));
    if target.exists() && !staging_path.exists() {
        return Err(Error("core_restore_requires_new_target"));
    }
    if staging_path.exists() {
        let empty = Dir::root(&staging_path, false)?;
        if empty.names()?.is_empty() {
            drop(empty);
            io(fs::remove_dir(&staging_path))?;
        }
    }
    let existed = staging_path.exists();
    let stage = Dir::root(&staging_path, !existed)?;
    let descriptor = json(
        &serde_json::json!({"format":"kouhai.core.restore.v1","backup_id":manifest.backup_id,"backup_manifest_sha":sha256(&backup.read("backup.json",8*1024*1024)?),"target_sha":sha256(target.as_os_str().as_encoded_bytes())}),
    )?;
    if !existed {
        stage.write_new("restore.json", &descriptor)?;
    }
    if stage.read("restore.json", 8192)? != descriptor {
        return Err(Error("core_restore_binding_mismatch"));
    }
    if stage
        .names()?
        .iter()
        .any(|n| !["restore.json", "lock", "core"].contains(&n.as_str()))
    {
        return Err(Error("core_unexpected_restore_entry"));
    }
    if !stage.exists("lock")? {
        stage.write_new("lock", b"")?;
    }
    let lock = stage.lock()?;
    // A prior process published the fully verified target and died before staging cleanup.
    if target.exists() {
        if stage.exists("core")? {
            return Err(Error("core_restore_requires_new_target"));
        }
        let published = CoreRoot::open(target, false)?;
        if json(&inventory(&published.root)?)? != json(&manifest.files)? {
            return Err(Error("core_restore_requires_new_target"));
        }
        crate::core_import::verify_open(&published)?;
        drop(published);
        cleanup_restore(stage, lock)?;
        return Ok(report("restored"));
    }
    let data = stage.sub("core", !stage.exists("core")?)?;
    known_entries(&data)?;
    for name in DIRS {
        data.sub(name, !data.exists(name)?)?;
    }
    for (relative, expected) in &manifest.files {
        if let Some((directory, name)) = relative.split_once('/') {
            if !DIRS.contains(&directory) || name.contains('/') {
                return Err(Error("core_invalid_backup_path"));
            }
            restore_file(
                &source.root.sub(directory, false)?,
                &data.sub(directory, false)?,
                name,
                expected,
                LIMIT,
            )?;
        } else {
            restore_file(&source.root, &data, relative, expected, DB_LIMIT)?;
        }
        fault("restore_copy");
    }
    if json(&inventory(&data)?)? != json(&manifest.files)? {
        return Err(Error("core_restore_digest_mismatch"));
    }
    let restored = CoreRoot::open(&data.path, false)?;
    crate::core_import::verify_open(&restored)?;
    drop(restored);
    fault("restore_prepared");
    if target.exists() {
        return Err(Error("core_destination_exists"));
    }
    Dir::publish_directory(&data.path, target)?;
    io(io(fs::File::open(parent))?.sync_all())?;
    fault("restore_published");
    cleanup_restore(stage, lock)?;
    Ok(report("restored"))
}

/// Reports are create-new, private, and contain only redacted operation results.
pub fn write_report(path: &Path, bytes: &[u8]) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error("core_absolute_report_required"));
    }
    let parent = path.parent().ok_or(Error("core_report_parent_required"))?;
    let name = path
        .file_name()
        .and_then(|x| x.to_str())
        .ok_or(Error("core_report_name_required"))?;
    Dir::root(parent, false)?.write_new(name, bytes)
}

/// Explicit initialization recovery never creates a Core without its owned bootstrap journal.
pub fn recover_bootstrap(target: &Path) -> Result<StorageReport> {
    validate_target(target)?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(Error("core_unsafe_target_path"))?;
    let staged = target
        .parent()
        .ok_or(Error("core_absolute_target_required"))?
        .join(format!(".{name}.kouhai-bootstrap"));
    if target.exists() || !staged.exists() {
        return Err(Error("core_no_bootstrap_to_recover"));
    }
    init(target, true)
}
