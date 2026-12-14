//! Private Unix store I/O. Data paths are generated names, never input metadata paths.
use crate::{Error, Result};
use std::{
    ffi::CString,
    fs::{self, File},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
};

pub(crate) struct Dir {
    file: File,
    pub path: PathBuf,
}
pub(crate) struct StoreLock(File);
impl Drop for StoreLock {
    fn drop(&mut self) {
        // Explicit unlock also releases the shared open-file-description lock when a
        // fork/dup has retained a descriptor. This guard drops after the connection.
        // SAFETY: the descriptor is live; unlocking has no pointer arguments.
        let _ = unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}
fn io<T>(v: std::io::Result<T>) -> Result<T> {
    v.map_err(|_| Error("archive_io_failed"))
}
fn cname(s: &str) -> Result<CString> {
    if s.is_empty() || s.contains(['/', '\\', '\0']) || s == "." || s == ".." {
        return Err(Error("unsafe_store_name"));
    }
    CString::new(s).map_err(|_| Error("unsafe_store_name"))
}
fn fdopen(parent: &File, name: &CString, flags: i32) -> Result<File> {
    // SAFETY: descriptor is live, CString is terminated, mode is used only with O_CREAT.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0o600,
        )
    };
    if fd < 0 {
        return Err(Error("archive_open_failed"));
    }
    // SAFETY: newly returned descriptor is owned exactly once.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn private(meta: &fs::Metadata, directory: bool) -> Result<()> {
    // SAFETY: geteuid has no pointer arguments or preconditions.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || (directory && !meta.is_dir())
        || (!directory && (!meta.is_file() || meta.nlink() != 1))
    {
        return Err(Error("unsafe_store_permissions_or_type"));
    }
    Ok(())
}
impl Dir {
    pub fn root(path: &Path, create: bool) -> Result<Self> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            io(std::env::current_dir())?.join(path)
        };
        let parts: Vec<_> = absolute
            .components()
            .filter(|c| !matches!(c, Component::RootDir | Component::CurDir))
            .collect();
        if parts.is_empty() || parts.iter().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(Error("unsafe_store_path"));
        }
        let mut file = io(File::open("/"))?;
        for (i, c) in parts.iter().enumerate() {
            let name =
                CString::new(c.as_os_str().as_bytes()).map_err(|_| Error("unsafe_store_path"))?;
            if create && i + 1 == parts.len() {
                // SAFETY: valid directory fd and terminated name; restrictive mode.
                if unsafe { libc::mkdirat(file.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    return Err(Error("store_exists_or_create_failed"));
                }
                io(file.sync_all())?;
            }
            file = fdopen(&file, &name, libc::O_RDONLY | libc::O_DIRECTORY)?;
            let meta = io(file.metadata())?;
            // Root-owned or user-owned ancestors only; writable ancestors require sticky protection.
            // SAFETY: geteuid has no pointer arguments or preconditions.
            let user = unsafe { libc::geteuid() };
            if i + 1 < parts.len()
                && ((meta.uid() != 0 && meta.uid() != user)
                    || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0))
            {
                return Err(Error("untrusted_store_ancestor"));
            }
        }
        private(&io(file.metadata())?, true)?;
        Ok(Self {
            file,
            path: absolute,
        })
    }
    pub fn sub(&self, name: &str, create: bool) -> Result<Self> {
        let c = cname(name)?;
        if create {
            // SAFETY: fd and CString are valid.
            if unsafe { libc::mkdirat(self.file.as_raw_fd(), c.as_ptr(), 0o700) } != 0 {
                return Err(Error("store_subdir_create_failed"));
            }
            self.sync()?;
        }
        let file = fdopen(&self.file, &c, libc::O_RDONLY | libc::O_DIRECTORY)?;
        private(&io(file.metadata())?, true)?;
        Ok(Self {
            file,
            path: self.path.join(name),
        })
    }
    pub fn sync(&self) -> Result<()> {
        io(self.file.sync_all())
    }
    pub fn exists(&self, name: &str) -> Result<bool> {
        let c = cname(name)?;
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: valid output storage; no following symlinks.
        let rc = unsafe {
            libc::fstatat(
                self.file.as_raw_fd(),
                c.as_ptr(),
                st.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc == 0 {
            return Ok(true);
        }
        if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
            Ok(false)
        } else {
            Err(Error("archive_stat_failed"))
        }
    }
    pub fn open(&self, name: &str, create: bool) -> Result<File> {
        let c = cname(name)?;
        let file = fdopen(
            &self.file,
            &c,
            if create {
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL
            } else {
                libc::O_RDONLY
            },
        )?;
        private(&io(file.metadata())?, false)?;
        Ok(file)
    }
    pub fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let f = self.open(name, false)?;
        if io(f.metadata())?.len() > limit as u64 {
            return Err(Error("archive_file_too_large"));
        }
        let mut bytes = Vec::new();
        io(f.take(limit as u64 + 1).read_to_end(&mut bytes))?;
        if bytes.len() > limit {
            return Err(Error("archive_file_too_large"));
        }
        Ok(bytes)
    }
    pub fn write_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut f = self.open(name, true)?;
        io(f.write_all(bytes))?;
        io(f.sync_all())?;
        self.sync()
    }
    pub fn remove(&self, name: &str) -> Result<()> {
        let c = cname(name)?;
        if !self.exists(name)? {
            return Ok(());
        }
        // Validate before unlinking; never remove unexpected links/devices.
        drop(self.open(name, false)?);
        // SAFETY: valid directory fd and basename.
        if unsafe { libc::unlinkat(self.file.as_raw_fd(), c.as_ptr(), 0) } != 0 {
            return Err(Error("archive_unlink_failed"));
        }
        self.sync()
    }
    pub fn promote(&self, from: &str, to: &str) -> Result<()> {
        drop(self.open(from, false)?);
        if self.exists(to)? {
            return Err(Error("archive_destination_exists"));
        }
        let a = cname(from)?;
        let b = cname(to)?;
        // SAFETY: both paths are generated basenames and directory fd is live.
        if unsafe {
            libc::renameat(
                self.file.as_raw_fd(),
                a.as_ptr(),
                self.file.as_raw_fd(),
                b.as_ptr(),
            )
        } != 0
        {
            return Err(Error("archive_rename_failed"));
        }
        self.sync()
    }
    pub fn names(&self) -> Result<Vec<String>> {
        // Private directory is owned by this user. Hostile same-UID mutation is outside the model.
        let path_meta = io(fs::symlink_metadata(&self.path))?;
        let fd_meta = io(self.file.metadata())?;
        if !path_meta.is_dir()
            || path_meta.ino() != fd_meta.ino()
            || path_meta.dev() != fd_meta.dev()
        {
            return Err(Error("store_path_changed"));
        }
        let mut out = Vec::new();
        for e in io(fs::read_dir(&self.path))? {
            out.push(
                io(e)?
                    .file_name()
                    .into_string()
                    .map_err(|_| Error("unexpected_store_entry"))?,
            );
        }
        out.sort();
        Ok(out)
    }
    /// Stable sibling flock serializes target creation/recovery before a directory exists.
    /// Caller first checks the absolute target's trusted ancestors.
    pub fn operation_lock(target: &Path) -> Result<StoreLock> {
        use std::os::unix::fs::OpenOptionsExt;
        let parent = target.parent().ok_or(Error("unsafe_store_path"))?;
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Error("unsafe_store_name"))?;
        let path = parent.join(format!(".{name}.kouhai-operation.lock"));
        let file = io(fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path))?;
        private(&io(file.metadata())?, false)?;
        // SAFETY: live descriptor, no pointer arguments.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(Error("store_busy"));
        }
        Ok(StoreLock(file))
    }
    /// Atomic no-replace publication. Never replace even a raced empty directory.
    pub fn publish_directory(from: &Path, to: &Path) -> Result<()> {
        let from =
            CString::new(from.as_os_str().as_bytes()).map_err(|_| Error("unsafe_store_path"))?;
        let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| Error("unsafe_store_path"))?;
        #[cfg(target_os = "macos")]
        // SAFETY: terminated path strings; RENAME_EXCL is the system no-replace flag.
        let rc = unsafe {
            libc::renameatx_np(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        #[cfg(target_os = "linux")]
        // SAFETY: terminated path strings and valid syscall arguments.
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let rc = -1;
        if rc != 0 {
            return Err(Error("core_no_replace_publication_failed"));
        }
        Ok(())
    }
    pub fn lock(&self) -> Result<StoreLock> {
        let f = self.open("lock", false)?;
        // SAFETY: live descriptor. The kernel releases flock even on process death.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(Error("store_busy"));
        }
        Ok(StoreLock(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directory_publication_never_overwrites_an_empty_existing_target() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-publish-{}", uuid::Uuid::new_v4()));
        let root = Dir::root(&base, true).unwrap();
        let source = root.sub("source", true).unwrap();
        source.write_new("preserve", b"synthetic").unwrap();
        let target = root.sub("target", true).unwrap();
        assert!(Dir::publish_directory(&source.path, &target.path).is_err());
        assert_eq!(source.read("preserve", 100).unwrap(), b"synthetic");
        assert!(target.names().unwrap().is_empty());
        let new_path = base.join("new");
        Dir::publish_directory(&source.path, &new_path).unwrap();
        assert_eq!(
            Dir::root(&new_path, false)
                .unwrap()
                .read("preserve", 100)
                .unwrap(),
            b"synthetic"
        );
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn operation_lock_serializes_before_target_creation() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-operation-{}", uuid::Uuid::new_v4()));
        let root = Dir::root(&base, true).unwrap();
        let target = root.path.join("new");
        let first = Dir::operation_lock(&target).unwrap();
        assert!(Dir::operation_lock(&target).is_err());
        drop(first);
        drop(Dir::operation_lock(&target).unwrap());
        assert!(!target.exists());
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn copied_descriptor_does_not_keep_a_dropped_store_locked() {
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kouhai-mb003-lock-{}", uuid::Uuid::new_v4()));
        let dir = Dir::root(&path, true).unwrap();
        dir.write_new("lock", b"").unwrap();
        let first = dir.lock().unwrap();
        let copied = first.0.try_clone().unwrap();
        assert!(dir.lock().is_err());
        drop(first);
        let second = dir.lock().unwrap();
        drop(copied);
        assert!(dir.lock().is_err());
        drop(second);
        drop(dir);
        fs::remove_dir_all(path).unwrap();
    }
}
