//! macOS development boundary. Same effective UID, not distribution signing identity.
use super::*;
use std::{
    env,
    ffi::CStr,
    fs::{self, File, OpenOptions},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
};
const UNSAFE: &str = "UNSAFE_RUNTIME_PATH";
pub fn uid() -> u32 {
    unsafe { libc::geteuid() }
}
pub fn home() -> Result<PathBuf> {
    static HOME: std::sync::OnceLock<Result<PathBuf>> = std::sync::OnceLock::new();
    HOME.get_or_init(account_home).clone()
}
fn account_home() -> Result<PathBuf> {
    // Before starting any threads, use the account database, never $HOME supplied by a launcher.
    unsafe {
        let p = libc::getpwuid(uid());
        if p.is_null() {
            return Err(UNSAFE);
        }
        Ok(PathBuf::from(
            CStr::from_ptr((*p).pw_dir).to_str().map_err(|_| UNSAFE)?,
        ))
    }
}
pub struct Config {
    pub action: String,
    pub root: PathBuf,
    pub socket: PathBuf,
    pub admin: PathBuf,
    pub fixtures: bool,
    pub delay: Duration,
    pub response: String,
    pub crash: bool,
    pub history: bool,
    pub clock: Option<i64>,
    pub decision: String,
    pub decision_delay: u64,
    pub fault: String,
}
fn safe_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_-.".contains(&x))
}
impl Config {
    pub fn parse() -> Result<Self> {
        let support = home()?.join("Library/Application Support");
        let mut args = env::args().skip(1);
        let action = args.next().ok_or("COMMAND_REQUIRED")?;
        let mut root = support.join("KOUHAI Runtime Dev-B");
        let mut name = None;
        let (mut history, mut clock, mut decision, mut decision_delay, mut fault) =
            (false, None, String::from("silent"), 0u64, String::new());
        let (mut fixtures, mut crash, mut delay, mut response) =
            (false, false, 240, "normal".to_owned());
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--data-dir" => root = PathBuf::from(args.next().ok_or(INVALID)?),
                "--socket" => name = Some(PathBuf::from(args.next().ok_or(INVALID)?)),
                "--fixtures" => fixtures = true,
                "--history-b9" => history = true,
                "--clock" => clock = Some(clock::parse(&args.next().ok_or(INVALID)?)?),
                "--decision" => decision = args.next().ok_or(INVALID)?,
                "--decision-delay-ms" => {
                    decision_delay = args.next().and_then(|x| x.parse().ok()).ok_or(INVALID)?
                }
                "--decision-fault" => fault = args.next().ok_or(INVALID)?,
                "--crash-after-commit" => crash = true,
                "--delay-ms" => delay = args.next().and_then(|x| x.parse().ok()).ok_or(INVALID)?,
                "--response" => response = args.next().ok_or(INVALID)?,
                _ => return Err(INVALID),
            }
        }
        let leaf = root.file_name().and_then(|x| x.to_str()).ok_or(UNSAFE)?;
        let temp = root.parent() == Some(Path::new("/private/tmp"))
            && leaf.strip_prefix("kouhai-rt-").is_some_and(safe_name);
        let dev = root.parent() == Some(support.as_path())
            && (leaf == "KOUHAI Runtime Dev"
                || leaf
                    .strip_prefix("KOUHAI Runtime Dev-")
                    .is_some_and(safe_name));
        if !(temp || dev)
            || root
                .components()
                .any(|x| matches!(x, std::path::Component::ParentDir))
        {
            return Err(UNSAFE);
        }
        if (!temp || !fixtures)
            && (clock.is_some() || decision != "silent" || decision_delay != 0 || !fault.is_empty())
            || !matches!(
                decision.as_str(),
                "silent" | "send" | "defer" | "invalid" | "cancel" | "timeout" | "stale" | "fail"
            )
            || !matches!(
                fault.as_str(),
                "" | "crash"
                    | "rollback"
                    | "context"
                    | "notify-denied"
                    | "notify-unknown"
                    | "notify-failed"
            )
            || decision_delay > 30000
            || !(10..=10000).contains(&delay)
            || !matches!(
                response.as_str(),
                "normal" | "alternate" | "fail" | "cancel"
            )
            || (crash || response != "normal") && !fixtures
            || crash && !temp
        {
            return Err(INVALID);
        }
        let socket = name.unwrap_or_else(|| root.join("runtime.sock"));
        let admin = root.join("control.sock");
        if socket.parent() != Some(root.as_path())
            || socket == admin
            || !socket
                .file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|x| safe_name(x) && x.ends_with(".sock"))
            || socket.as_os_str().len() >= 104
            || admin.as_os_str().len() >= 104
        {
            return Err(UNSAFE);
        }
        Ok(Self {
            action,
            root,
            socket,
            admin,
            fixtures,
            delay: Duration::from_millis(delay),
            response,
            history,
            clock,
            decision,
            decision_delay,
            fault,
            crash,
        })
    }
    pub fn directory(&self, create: bool) -> Result<File> {
        let path = &self.root;
        for p in path.ancestors().skip(1) {
            let m = fs::symlink_metadata(p).map_err(|_| UNSAFE)?;
            if !m.is_dir()
                || (m.uid() != 0 && m.uid() != uid())
                || m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0
            {
                return Err(UNSAFE);
            }
        }
        if create {
            if let Err(e) = fs::DirBuilder::new().mode(0o700).create(path) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(UNSAFE);
                }
            }
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
            .map_err(|_| "OFFLINE")?;
        let m = file.metadata().map_err(|_| UNSAFE)?;
        if m.uid() != uid()
            || m.mode() & 0o777 != 0o700
            || path.canonicalize().map_err(|_| UNSAFE)? != *path
        {
            return Err(UNSAFE);
        }
        Ok(file)
    }
    pub fn files(&self, dir: &File) -> Result<()> {
        let before = dir.metadata().map_err(|_| UNSAFE)?;
        let now = fs::symlink_metadata(&self.root).map_err(|_| UNSAFE)?;
        if identity(&before) != identity(&now)
            || !now.is_dir()
            || now.mode() & 0o777 != 0o700
            || now.uid() != uid()
        {
            return Err(UNSAFE);
        }
        for name in [
            "interactive.sqlite",
            "interactive.sqlite-journal",
            "interactive.sqlite-shm",
            "interactive.sqlite-wal",
            "runtime.log",
        ] {
            match fs::symlink_metadata(self.root.join(name)) {
                Ok(m) if private(&m) && m.is_file() => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(UNSAFE),
            }
        }
        Ok(())
    }
    pub fn log(&self) -> Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.root.join("runtime.log"))
            .map_err(|_| UNSAFE)?;
        let m = f.metadata().map_err(|_| UNSAFE)?;
        if !private(&m) || !m.is_file() {
            return Err(UNSAFE);
        }
        Ok(f)
    }
}
fn identity(m: &fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}
fn private(m: &fs::Metadata) -> bool {
    m.uid() == uid() && m.nlink() == 1 && m.mode() & 0o777 == 0o600
}
pub fn socket_id(path: &Path) -> Result<(u64, u64)> {
    let m = fs::symlink_metadata(path).map_err(|_| "OFFLINE")?;
    if !private(&m) || !m.file_type().is_socket() {
        return Err(UNSAFE);
    }
    Ok(identity(&m))
}
pub struct Bound {
    pub listener: UnixListener,
    path: PathBuf,
    stamp: (u64, u64),
}
impl Bound {
    pub fn bind(path: &Path) -> Result<Self> {
        // Caller holds the exclusive directory lock. Never unlink on timeout, permission
        // error, a live listener, or if the inode/type changed during the probe.
        if fs::symlink_metadata(path).is_ok() {
            let stamp = socket_id(path)?;
            let probe = connect(path);
            if !matches!(probe, Err("REFUSED")) || socket_id(path)? != stamp {
                return Err("SOCKET_IN_USE");
            }
            fs::remove_file(path).map_err(|_| UNSAFE)?;
        }
        unsafe {
            libc::umask(0o177);
        }
        let bound = UnixListener::bind(path);
        unsafe {
            libc::umask(0o077);
        }
        let listener = bound.map_err(|_| "BIND_FAILED")?;
        listener.set_nonblocking(true).map_err(|_| UNSAFE)?;
        Ok(Self {
            listener,
            path: path.into(),
            stamp: socket_id(path)?,
        })
    }
    pub fn valid(&self) -> bool {
        socket_id(&self.path) == Ok(self.stamp)
    }
}
impl Drop for Bound {
    fn drop(&mut self) {
        if self.valid() {
            let _ = fs::remove_file(&self.path);
        }
    }
}
pub fn peer(stream: &UnixStream) -> Result<i32> {
    let fd = stream.as_raw_fd();
    let (mut user, mut group, mut pid) = (0, 0, 0i32);
    let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
    // The OS supplies credentials on both ends; no PID/UID asserted by a request is trusted.
    if unsafe { libc::getpeereid(fd, &mut user, &mut group) } != 0
        || user != uid()
        || unsafe {
            libc::getsockopt(
                fd,
                0,
                libc::LOCAL_PEERPID,
                (&mut pid as *mut i32).cast(),
                &mut len,
            )
        } != 0
        || pid <= 0
    {
        return Err("PEER_REJECTED");
    }
    Ok(pid)
}
pub fn connect(path: &Path) -> Result<UnixStream> {
    use std::os::fd::FromRawFd;
    let stamp = socket_id(path)?;
    // Nonblocking connect also fails closed on a saturated listening queue.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err("OFFLINE");
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    stream.set_nonblocking(true).map_err(|_| "OFFLINE")?;
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as _;
    addr.sun_len = std::mem::size_of_val(&addr) as _;
    for (a, b) in addr
        .sun_path
        .iter_mut()
        .zip(path.as_os_str().as_encoded_bytes())
    {
        *a = *b as _;
    }
    if unsafe {
        libc::connect(
            fd,
            (&addr as *const libc::sockaddr_un).cast(),
            addr.sun_len as _,
        )
    } != 0
    {
        return Err(
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECONNREFUSED) {
                "REFUSED"
            } else {
                "OFFLINE"
            },
        );
    }
    if socket_id(path)? != stamp {
        return Err(UNSAFE);
    }
    peer(&stream)?;
    stream.set_nonblocking(false).map_err(|_| "OFFLINE")?;
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout).map_err(|_| "OFFLINE")?;
    stream.set_write_timeout(timeout).map_err(|_| "OFFLINE")?;
    Ok(stream)
}
