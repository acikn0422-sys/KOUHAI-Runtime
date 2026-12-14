//! macOS Interactive Runtime. A single poll loop serializes the SQLite writer,
//! subscription cutovers and post-commit publication. No AppKit lifetime dependency.
mod clock;
mod context;
pub mod gateway;
mod history;
mod initiative;
mod local;
mod provider;
mod store;
mod wire;
use local::{Bound, Config};
use provider::{Job, TestProvider};
use rusqlite::Connection as Db;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    io::{ErrorKind, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use wire::*;
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn shutdown(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}
const TIMEOUT: Duration = Duration::from_secs(4);

struct Client {
    stream: UnixStream,
    control: bool,
    ready: bool,
    watermark: Option<i64>,
    input: Vec<u8>,
    output: VecDeque<u8>,
    read_since: Instant,
    write_since: Instant,
    closed: bool,
}
impl Client {
    fn new(stream: UnixStream, control: bool) -> Result<Self> {
        local::peer(&stream)?;
        stream.set_nonblocking(true).map_err(|_| "IO")?;
        Ok(Self {
            stream,
            control,
            ready: false,
            watermark: None,
            input: vec![],
            output: VecDeque::new(),
            read_since: Instant::now(),
            write_since: Instant::now(),
            closed: false,
        })
    }
    fn queue(&mut self, data: &[u8]) {
        if data.len() > FRAME || self.output.len() + data.len() > 2 * FRAME {
            self.closed = true;
            return;
        }
        if self.output.is_empty() {
            self.write_since = Instant::now();
        }
        self.output.extend(data);
    }
    fn flush(&mut self) {
        if self.output.is_empty() {
            return;
        }
        let slice = self.output.as_slices().0;
        match self.stream.write(&slice[..slice.len().min(65536)]) {
            Ok(0) => self.closed = true,
            Ok(n) => {
                self.output.drain(..n);
                self.write_since = Instant::now();
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            _ => self.closed = true,
        }
    }
    fn read(&mut self) {
        let mut buf = [0; 16384];
        match self.stream.read(&mut buf) {
            Ok(0) => self.closed = true,
            Ok(n) => {
                if self.ready && self.input.is_empty() {
                    self.read_since = Instant::now();
                }
                self.input.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => (),
            _ => self.closed = true,
        }
    }
    fn expired(&self) -> bool {
        self.closed
            || (!self.ready || !self.input.is_empty()) && self.read_since.elapsed() > TIMEOUT
            || !self.output.is_empty() && self.write_since.elapsed() > TIMEOUT
    }
}
struct Runtime<'a> {
    config: &'a Config,
    db: Db,
    instance: String,
    provider: TestProvider,
    engine: initiative::Engine,
    jobs: VecDeque<Job>,
    next: Instant,
}
type Reply = (Value, Option<Vec<u8>>);
impl Runtime<'_> {
    fn handle(&mut self, t: &str, key: &str, b: &Value) -> Result<Reply> {
        let db = &self.db;
        let body = match t {
            "status.get" => {
                json!({"state":"READY","instance_id":self.instance,"session_id":"main","can_stream":true,
     "notification_permission":"UNDETERMINED","service_state":"RUNNING","preferences_revision":store::prefs(db)?["revision"]})
            }
            "session.get" => store::session(db)?,
            "preferences.get" => store::prefs(db)?,
            "preferences.set" => {
                let saved = store::set_prefs(db, b)?;
                self.engine.changed();
                saved
            }
            "notification.request" => json!({"notification_permission":"UNDETERMINED"}),
            "operation.get" => store::operation(db, &id(&b["operation_id"])?)?,
            "delivery.ack" => return store::ack(db, b),
            "history.sync" | "history.page" => store::history(db, b, t == "history.sync")?,
            "audit.page" => store::audit(db, b)?,
            "send" => {
                let (op, event) = store::accept(db, key, b["text"].as_str().ok_or(INVALID)?)?;
                if event.is_some() {
                    if self.config.crash {
                        std::process::exit(86)
                    }
                    if self.jobs.is_empty() {
                        self.next = Instant::now() + self.config.delay;
                    }
                    self.jobs
                        .push_back(Job::new(key.into(), id(&op["reply_id"])?));
                }
                return Ok((op, event));
            }
            _ => return Err(INVALID),
        };
        Ok((body, None))
    }
    fn request(&mut self, c: &mut Client, line: &[u8]) -> Option<Vec<u8>> {
        let Ok(v) = decode(line) else {
            c.closed = true;
            return None;
        };
        let t = v["type"].as_str()?;
        let key = v["id"].as_str()?;
        match validate(&v, c.ready).and_then(|()| {
            let body = &v["body"];
            if t == "history.sync" {
                // Continuations are valid only for the cut taken on this connection.
                // After EOF the first sync must sample a new H and subscribe again.
                if let Some(high) = body.get("through_seq") {
                    if Some(uint(high)?) != c.watermark {
                        return Err(INVALID);
                    }
                }
            }
            self.handle(t, &key.to_ascii_lowercase(), body)
        }) {
            Ok((body, event)) => {
                c.ready = true;
                // No yield or other writer between reading the high water mark and subscription.
                if t == "history.sync" {
                    c.watermark = body["through_seq"].as_i64();
                }
                c.queue(&frame("ok", t, key, body));
                event
            }
            Err(code) => {
                c.queue(&error(t, key, code));
                None
            }
        }
    }
    // Owner-only development control socket. Never dispatched by v1; no text, model,
    // opportunity or arbitrary command arguments. Fixtures require explicit opt-in.
    fn control(&mut self, c: &mut Client, line: &[u8], clients: usize) -> Result<Option<Vec<u8>>> {
        let mut event = None;
        let command = std::str::from_utf8(line).map_err(|_| INVALID)?;
        let state = match command {
            s if self.config.clock.is_some()
                && s.split_once(' ').is_some_and(|(a, k)| {
                    k == self.instance
                        && (a.starts_with("tick=") || a.starts_with("event=") || a == "cancel")
                }) =>
            {
                let command = s.split_once(' ').ok_or(INVALID)?.0;
                self.engine.control(&self.db, command)?;
                "CONTROLLED"
            }
            "status" => "RUNNING",
            s if s.strip_prefix("stop ") == Some(self.instance.as_str()) => {
                STOP.store(true, Ordering::Relaxed);
                "STOPPING"
            }
            s if self.config.fixtures
                && s.strip_prefix("inject ") == Some(self.instance.as_str()) =>
            {
                event = Some(store::fixture(&self.db)?);
                "INJECTED"
            }
            _ => "DENIED",
        };
        let mut bytes =
            json!({"process":state,"pid":std::process::id(),"v":1,"instance_id":self.instance,
     "session":store::session(&self.db)?,"transport":"AF_UNIX","clients":clients,"mode":"DRY_RUN",
     "provider":"TEST","proactive":self.engine.status(&self.db)?,"real_budget":0,"fixtures":self.config.fixtures})
            .to_string()
            .into_bytes();
        bytes.push(b'\n');
        c.queue(&bytes);
        c.flush();
        c.closed = true;
        Ok(event)
    }
    fn run(&mut self, dir: &std::fs::File, data: &Bound, admin: &Bound) -> Result<()> {
        let mut clients: Vec<Client> = vec![];
        let mut store_retries = 0;
        while !STOP.load(Ordering::Relaxed) {
            clients.retain(|c| !c.expired());
            let pollfd = |fd, events| libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            let mut fds = vec![
                pollfd(data.listener.as_raw_fd(), libc::POLLIN),
                pollfd(admin.listener.as_raw_fd(), libc::POLLIN),
            ];
            let mut delay = if self.jobs.is_empty() {
                500
            } else {
                self.next
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(500) as i32
            };
            for c in &clients {
                let mut events = libc::POLLIN;
                if !c.output.is_empty() {
                    events |= libc::POLLOUT;
                }
                if c.input.contains(&10) {
                    delay = 0;
                }
                fds.push(pollfd(c.stream.as_raw_fd(), events));
            }
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, delay) };
            if rc < 0 {
                if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err("POLL_FAILED");
            }
            if !data.valid() || !admin.valid() {
                return Err("SOCKET_REPLACED");
            }
            self.config.files(dir)?;
            for i in 0..clients.len() {
                let flags = fds[i + 2].revents;
                if flags & (libc::POLLERR | libc::POLLNVAL) != 0 {
                    clients[i].closed = true;
                    continue;
                }
                if flags & libc::POLLOUT != 0 {
                    clients[i].flush();
                }
                if flags & (libc::POLLIN | libc::POLLHUP) != 0 && !clients[i].input.contains(&10) {
                    clients[i].read();
                }
                // Limit work per peer. Buffered lines are serviced again before sleeping.
                for _ in 0..8 {
                    let count = clients
                        .iter()
                        .filter(|c| c.ready && !c.control && !c.closed)
                        .count();
                    let c = &mut clients[i];
                    if c.closed {
                        break;
                    }
                    let max = if c.control { 128 } else { FRAME };
                    let Some(end) = c.input.iter().position(|x| *x == 10) else {
                        if c.input.len() >= max {
                            c.closed = true;
                        }
                        break;
                    };
                    if end >= max {
                        c.closed = true;
                        break;
                    }
                    let line = c.input.drain(..=end).collect::<Vec<_>>();
                    if c.ready {
                        c.read_since = Instant::now();
                    }
                    let event = if c.control {
                        self.control(c, &line[..end], count).unwrap_or_else(|_| {
                            c.closed = true;
                            None
                        })
                    } else {
                        self.request(c, &line[..end])
                    };
                    if let Some(e) = event {
                        publish(&mut clients, &e);
                    }
                }
            }
            for (index, bound) in [data, admin].iter().enumerate() {
                if fds[index].revents & libc::POLLIN == 0 {
                    continue;
                }
                let control = index == 1;
                if let Ok((stream, _)) = bound.listener.accept() {
                    if clients.iter().filter(|c| c.control == control).count()
                        < if control { 4 } else { 16 }
                    {
                        if let Ok(c) = Client::new(stream, control) {
                            clients.push(c);
                        }
                    }
                }
            }
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            if let Some(event) = self.engine.poll(&self.db, self.config)? {
                publish(&mut clients, &event)
            }
            if Instant::now() >= self.next {
                if let Some(job) = self.jobs.front_mut() {
                    // A transient SQLite lock must not drop every connected desktop.
                    // Retry the same DB transition, never the request or a provider call.
                    let (event, done) = match job.advance(
                        &self.db,
                        &self.provider,
                        self.engine.now(),
                        self.config.history,
                    ) {
                        Err(STORE) if store_retries < 3 => {
                            store_retries += 1;
                            self.next = Instant::now() + Duration::from_millis(100);
                            continue;
                        }
                        Err(STORE) => (store::fail(&self.db, &job.op, &job.reply, STORE)?, true),
                        other => other?,
                    };
                    if event.is_empty() {
                        self.next = Instant::now() + Duration::from_millis(15);
                        continue;
                    }
                    store_retries = 0;
                    publish(&mut clients, &event);
                    if done {
                        self.jobs.pop_front();
                    }
                    self.next = Instant::now() + self.config.delay;
                }
            }
        }
        store::interrupt(&self.db)
    }
}
fn publish(clients: &mut [Client], event: &[u8]) {
    for c in clients
        .iter_mut()
        .filter(|c| c.watermark.is_some() && !c.closed)
    {
        c.queue(event);
    }
}
fn serve(config: &Config) -> Result<()> {
    let dir = config.directory(true)?;
    dir.try_lock().map_err(|_| "ALREADY_RUNNING")?;
    config.files(&dir)?;
    unsafe {
        libc::signal(libc::SIGTERM, shutdown as *const () as _);
        libc::signal(libc::SIGINT, shutdown as *const () as _);
    }
    let data = Bound::bind(&config.socket)?;
    let admin = Bound::bind(&config.admin)?;
    clock::set_controlled(config.clock);
    let db = store::open(&config.root.join("interactive.sqlite"))?;
    let mut rt = Runtime {
        config,
        engine: initiative::Engine::new(&db, config)?,
        db,
        instance: uuid(),
        provider: TestProvider(config.response.clone()),
        jobs: VecDeque::new(),
        next: Instant::now(),
    };
    eprintln!(
        "DRY_RUN v1 TEST RUNNING pid={} instance={}",
        std::process::id(),
        rt.instance
    );
    let result = rt.run(&dir, &data, &admin);
    rt.db.close().map_err(|_| STORE)?;
    eprintln!("DRY_RUN v1 TEST STOPPED");
    result
}
fn control(config: &Config, action: &str) -> Result<Value> {
    // Bind state-changing requests to a verified PID and an observed boot UUID.
    // A replaced instance cannot act on stale stop/inject commands. No kill(pid).
    let expected = if action == "status" {
        None
    } else {
        Some(control(config, "status")?)
    };
    let mut socket = local::connect(&config.admin)?;
    let pid = local::peer(&socket)?;
    if let Some(status) = expected {
        if status["process"] != "RUNNING" || status["pid"] != pid {
            return Err("INSTANCE_CHANGED");
        }
        let instance = id(&status["instance_id"])?;
        writeln!(socket, "{action} {instance}").map_err(|_| "OFFLINE")?;
    } else {
        writeln!(socket, "status").map_err(|_| "OFFLINE")?;
    }
    let mut answer = vec![];
    socket
        .take(2048)
        .read_to_end(&mut answer)
        .map_err(|_| "OFFLINE")?;
    let v: Value = serde_json::from_slice(&answer).map_err(|_| "OFFLINE")?;
    if v["pid"] != pid || v["v"] != 1 || v["provider"] != "TEST" || v["mode"] != "DRY_RUN" {
        return Err("FOREIGN_CONTROL");
    }
    if action == "inject" && v["process"] == "DENIED" && v["fixtures"] == false {
        return Err("FIXTURES_DISABLED");
    }
    if v["process"]
        != match action {
            "stop" => "STOPPING",
            "inject" => "INJECTED",
            _ => "RUNNING",
        }
    {
        return Err("INSTANCE_CHANGED");
    }
    Ok(v)
}
fn command() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    let cfg = Config::parse()?;
    let action = cfg.action.as_str();
    if action == "serve" {
        return serve(&cfg);
    }
    if !matches!(action, "start" | "stop" | "status" | "inject") {
        return Err(INVALID);
    }
    let dir = cfg.directory(action == "start")?;
    cfg.files(&dir)?;
    if action == "start" {
        if let Ok(v) = control(&cfg, "status") {
            println!("{v}");
            return Err("ALREADY_RUNNING");
        }
        let log = cfg.log()?;
        let mut cmd = Command::new(std::env::current_exe().map_err(|_| "NO_EXECUTABLE")?);
        cmd.arg("serve")
            .args(std::env::args_os().skip(2))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log);
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut child = cmd.spawn().map_err(|_| "START_FAILED")?;
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(50));
            if child.try_wait().map_err(|_| "WAIT_FAILED")?.is_some() {
                return Err("START_FAILED_CHECK_RUNTIME_LOG");
            }
            if let Ok(v) = control(&cfg, "status") {
                if v["pid"] == child.id() {
                    println!("{v}");
                    return Ok(());
                }
            }
        }
        return Err("START_TIMEOUT");
    }
    let v = control(&cfg, action)?;
    if action == "stop" {
        for _ in 0..80 {
            if dir.try_lock().is_ok() {
                println!("STOPPED instance={}", v["instance_id"]);
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Err("STOP_TIMEOUT");
    }
    println!("{v}");
    Ok(())
}
fn main() {
    if let Err(e) = command() {
        eprintln!("DRY_RUN v1 TEST {e}");
        std::process::exit(1);
    }
}
