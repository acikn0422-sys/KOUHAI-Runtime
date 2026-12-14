"""Black box tests. All writers, including fault fixtures, are confined to new profiles."""
import ctypes, json, os, signal, socket, sqlite3, stat, subprocess, sys, tempfile, time, uuid
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

BIN = Path(sys.argv[1]).resolve()
count = 0

def check(ok, label):
    global count
    if not ok:
        raise AssertionError(label)
    count += 1
    print(f"PASS {count} {label}", flush=True)

def wait_for(f, seconds=7):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if f():
            return
        time.sleep(.035)
    raise TimeoutError("fixture deadline")

def uid():
    return str(uuid.uuid4())

def profile():
    return Path(tempfile.mkdtemp(prefix="kouhai-rt-", dir="/private/tmp"))

class Server:
    def __init__(self, root=None):
        self.root = root or profile()
        self.sock = self.root / "runtime.sock"
        self.db = self.root / "interactive.sqlite"
        self.p = None

    def run(self, action, *args, ok=True):
        r = subprocess.run([BIN, action, "--data-dir", self.root, *args], capture_output=True, text=True, timeout=6)
        if (r.returncode == 0) != ok:
            raise AssertionError(f"{action} rc={r.returncode} {r.stderr}")
        return r.stdout if ok else r.stderr

    def state(self):
        return json.loads(self.run("status"))

    def start(self, *args):
        assert self.p is None or self.p.poll() is not None
        self.p = subprocess.Popen([BIN, "serve", "--data-dir", self.root, *args],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        def up():
            if self.p.poll() is not None:
                raise AssertionError(self.p.stderr.read())
            if not (self.root / "control.sock").exists():
                return False
            try:
                return self.state()["pid"] == self.p.pid
            except AssertionError:
                return False
        wait_for(up)
        return self.state()

    def stop(self):
        self.run("stop")
        assert self.p.wait(5) == 0
        assert not self.sock.exists()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.p and self.p.poll() is None:
            self.p.send_signal(signal.SIGCONT)
            self.p.terminate()
            try:
                self.p.wait(4)
            except subprocess.TimeoutExpired:
                self.p.kill()
                self.p.wait(4)

def peer_uid(sock):
    user, group = ctypes.c_uint(), ctypes.c_uint()
    assert ctypes.CDLL(None).getpeereid(sock.fileno(), ctypes.byref(user), ctypes.byref(group)) == 0
    return user.value

def raw(path):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(7)
    sock.connect(str(path))
    return sock

def frame(t, body=None, key=None, **extra):
    return dict({"v": 1, "kind": "request", "mode": "DRY_RUN", "id": key or uid(),
                 "type": t, "body": {} if body is None else body}, **extra)

def line(v):
    return (json.dumps(v, ensure_ascii=False) + "\n").encode()

def send_body(text):
    return {"session_id": "main", "text": text}

class Client:
    def __init__(self, srv, handshake=True):
        self.s = raw(srv.sock)
        self.reader = self.s.makefile("rb")
        self.events = []
        if handshake:
            self.status = self.call("status.get")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.reader.close()
        self.s.close()

    def read(self):
        row = self.reader.readline(1048577)
        assert 0 < len(row) <= 1048576 and row.endswith(b"\n")
        v = json.loads(row)
        assert v["v"] == 1 and v["mode"] == "DRY_RUN"
        return v

    def call(self, t, body=None, key=None, err=None, **extra):
        v = frame(t, body, key, **extra)
        self.s.sendall(line(v))
        while True:
            r = self.read()
            if r["kind"] == "event":
                self.events.append(r)
                continue
            assert r["id"] == v["id"] and r["type"] == t
            if err:
                assert r["kind"] == "error" and r["body"]["code"] == err, r["kind"]
            else:
                assert r["kind"] == "ok", r["body"].get("code")
            return r["body"]

    def event(self, t):
        e = self.events.pop(0) if self.events else self.read()
        assert e["kind"] == "event" and e["type"] == t, e["type"]
        return e["body"]

    def sync(self, after=0, limit=100, **kw):
        return self.call("history.sync", {"session_id": "main", "after_seq": after, "limit": limit, **kw})

def malformed(srv, payload):
    with raw(srv.sock) as s:
        try:
            s.sendall(payload)
            return s.recv(1) == b""
        except (ConnectionResetError, BrokenPipeError):
            return True

def database(srv):
    with closing(sqlite3.connect(srv.db.as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")  # Same snapshot for all counts while the writer is active.
        assert db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
        assert not list(db.execute("PRAGMA foreign_key_check"))
        created, = db.execute("SELECT created FROM session WHERE id='main'").fetchone()
        rows = list(db.execute("""SELECT m.seq,m.id,m.origin,m.cause,e.id,e.event_seq FROM messages m
            JOIN events e ON m.id=e.message_id AND e.cause=m.cause AND e.kind='COMMIT'
            WHERE m.provider='TEST' AND m.lifecycle='COMMITTED' ORDER BY m.seq"""))
        n, = db.execute("SELECT count(*) FROM messages").fetchone()
        assert len(rows) == n == db.execute("SELECT count(*) FROM events WHERE kind='COMMIT'").fetchone()[0]
        assert [r[0] for r in rows] == list(range(1, n+1))
        assert len({r[1] for r in rows}) == len({r[4] for r in rows}) == n
        high = db.execute("SELECT coalesce(max(event_seq),0) FROM events").fetchone()[0]
        return dict(session="main", created=created, messages=n, high=high, rows=rows)

def lifecycle():
    with Server() as srv:
        before = srv.start()
        check(before["provider"] == "TEST" and before["real_budget"] == 0 and not before["fixtures"], "process RUNNING TEST, no budget or injection")
        with raw(srv.root / "control.sock") as control:
            control.sendall(("stop "+uid()+"\n").encode())
            check(json.loads(control.recv(2048))["process"]=="DENIED" and srv.state()["pid"]==srv.p.pid,
                  "stale instance stop rejected")
        check("FIXTURES_DISABLED" in srv.run("inject", ok=False), "default injection denied")
        check(stat.S_IMODE(srv.root.stat().st_mode) == 0o700 and all(stat.S_IMODE(p.stat().st_mode) == 0o600 for p in srv.root.iterdir()), "permissions 0700 / 0600")
        check("ALREADY_RUNNING" in srv.run("serve", ok=False) and srv.state()["pid"] == before["pid"], "duplicate instance rejected")
        with Client(srv) as c:
            check(peer_uid(c.s) == os.geteuid() and c.status["instance_id"] == before["instance_id"], "kernel peer UID + instance bound to running PID")
            check(c.call("session.get") == before["session"], "single main, schema initialized")
            c.call("inject", err="INVALID_REQUEST")
            check(c.sync()["messages"] == [], "no fixture on application protocol")
            srv.p.send_signal(signal.SIGINT)
            check(srv.p.wait(4) == 0 and not srv.sock.exists() and not c.reader.read(1), "SIGINT closes socket and client")
        srv.start()
        srv.p.kill()
        check(srv.p.wait(4) == -signal.SIGKILL and srv.sock.exists(), "crash leaves stale socket")
        again = srv.start()
        check(again["session"] == before["session"] and again["instance_id"] != before["instance_id"], "stale socket recovered, same session")
        srv.p.terminate()
        check(srv.p.wait(4) == 0 and not srv.sock.exists(), "SIGTERM cleanup")
        with closing(sqlite3.connect(srv.db)) as db:
            db.execute("PRAGMA user_version=99")
        original = srv.db.read_bytes()
        check("UNSUPPORTED_SCHEMA" in srv.run("serve", ok=False) and srv.db.read_bytes() == original, "unsupported version untouched")
    with Server() as srv:
        srv.start("--fixtures")
        srv.run("inject")
        srv.stop()
        with closing(sqlite3.connect(srv.db)) as db:
            db.execute("DELETE FROM events")
            db.commit()
        damaged=srv.db.read_bytes()
        check("JOURNAL_MISMATCH" in srv.run("serve",ok=False) and srv.db.read_bytes()==damaged, "missing journal fails closed without rebuild")
    with Server() as srv:
        srv.db.write_bytes(b"corrupt test")
        check("STORE_UNAVAILABLE" in srv.run("serve", ok=False) and srv.db.read_bytes() == b"corrupt test", "corrupt database never rebuilt")
        check("UNSAFE" in srv.run("serve", "--socket", str(srv.root.parent / "foreign.sock"), ok=False), "out-of-root socket refused")
        check("UNSAFE" in srv.run("serve", "--data-dir", "/private/tmp", ok=False), "shared directory refused")
    with Server() as srv:
        srv.root.chmod(0o755)
        check("UNSAFE" in srv.run("serve", ok=False), "world-accessible root refused")
        srv.root.chmod(0o700)
        alias = srv.root.with_name(srv.root.name+"-alias")
        alias.symlink_to(srv.root)
        check("UNSAFE" in srv.run("serve", "--data-dir", alias, ok=False) or not srv.db.exists(), "symlink root refused")
    for leaf in ["runtime.sock","interactive.sqlite","interactive.sqlite-journal","control.sock","runtime.log"]:
        with Server() as srv:
            target = srv.root/"fixture"
            target.write_bytes(b"sentinel")
            (srv.root/leaf).symlink_to(target)
            srv.run("serve", ok=False)
            check(target.read_bytes() == b"sentinel" and (srv.root/leaf).is_symlink(), f"refuse symlink {leaf}")
    with Server() as srv:
        target = srv.root/"sentinel"
        target.write_text("fixture")
        os.link(target,srv.db)
        check("UNSAFE" in srv.run("serve",ok=False), "hardlink refused")
    with Server() as srv, socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(srv.sock))
        srv.sock.chmod(0o600)
        listener.listen(1)
        inode = srv.sock.stat().st_ino
        check("SOCKET_IN_USE" in srv.run("serve",ok=False) and srv.sock.stat().st_ino == inode, "live foreign listener not unlinked")
    with Server() as srv:
        srv.sock = srv.root/"other.sock"
        srv.start("--socket", str(srv.sock))
        with Client(srv) as c:
            check(c.status["state"] == "READY", "custom private socket")
        srv.sock.rename(srv.root/"old.sock")
        srv.sock.write_bytes(b"sentinel")
        check(srv.p.wait(4) != 0 and srv.sock.read_bytes() == b"sentinel", "replacement survives server cleanup")

def protocol():
    with Server() as srv:
        srv.start("--fixtures", "--delay-ms", "50")
        with Client(srv, False) as c:
            for t, code, kw in [("session.get","INVALID_REQUEST",{}),("status.get","UNSUPPORTED_VERSION",dict(v=2)),
                                ("status.get","PERMISSION_DENIED",dict(mode="MOCK")),("status.get","INVALID_REQUEST",dict(extra=1))]:
                if kw.get("extra"):
                    check(malformed(srv,line(frame(t,**kw))),"unknown frame fields closed")
                    continue
                c.call(t,err=code,**kw)
                check(True,f"{t} rejects {code}")
            a,b = frame("status.get"), frame("session.get")
            c.s.sendall(line(a)[:15])
            time.sleep(.04)
            c.s.sendall(line(a)[15:] + line(b))
            check(c.read()["id"] == a["id"] and c.read()["id"] == b["id"], "split + coalesced frames, correlated")
            for t,body in [("send",send_body(" ")),("send",send_body("雨"*21846)),("history.sync",dict(session_id="main",after_seq=1,limit=2)),
                           ("history.page",dict(session_id="main",before_seq=1,limit=101)),("history.sync",dict(session_id="main",after_seq=0,limit=1,through_seq=1)),
                           ("send",dict(send_body("test"),origin="PROACTIVE"))]:
                c.call(t,body,err="INVALID_REQUEST")
            check(c.call("session.get")["last_seq"] == 0, "invalid/expired cursor, limit, body length and origin rejected")
            p=c.call("preferences.set",dict(expected_revision=0,patch={"timezone":"Asia/Singapore","paused":True}))
            c.call("preferences.set",dict(expected_revision=0,patch={}),err="STALE_REVISION")
            check(p["revision"] == 1 and c.call("preferences.get") == p,"atomic preference revision")
        for label,bad in [("invalid UTF-8",b'{"x":"\xff"}\n'),("invalid JSON",b'{a}\n'),("duplicate key",b'{"v":1,"\\u0076":2}\n'),
                          ("oversize", b"x"*1048576+b"\n"),("incomplete frame timeout",b'{"v":1')]:
            check(malformed(srv,bad),label)
        with Client(srv) as a, Client(srv) as b:
            a.sync()
            b.sync()
            key=uid()
            body=send_body("合成\nテスト 🌱")
            op=a.call("send",body,key)
            check(op["state"]=="ACCEPTED" and database(srv)["messages"]==1,"USER committed before reply")
            copy=b.call("send",body,key.upper())
            check(copy["reply_id"]==op["reply_id"],"same logical retry")
            a.call("send",send_body("other"),key,err="ID_CONFLICT")
            check(a.event("message.committed")==b.event("message.committed"), "different body rejected, same USER pushed to both clients")
            deltas=[a.event("stream.delta") for _ in range(4)]
            check([x["part"] for x in deltas]==list(range(4)) and deltas[0]["message_id"]==op["reply_id"],"ordered temporary TEST delta")
            reply=a.event("message.committed")["message"]
            check(reply["origin"]=="REACTIVE" and reply["text"]=="".join(x["text"] for x in deltas),"authoritative final")
            check(a.call("operation.get",{"operation_id":key})["state"]=="COMMITTED", "committed operation")
            audit=a.call("audit.page",dict(after_audit_seq=0,limit=10))
            check(len(audit["records"])==2 and "text" not in json.dumps(audit), "persistent audit with no message text")
            srv.run("inject")
            check(a.event("message.committed")["message"]["origin"]=="PROACTIVE","unsolicited live TEST push")
        with Client(srv) as c:
            c.call("history.sync",dict(session_id="main",after_seq=0,limit=1,through_seq=1),err="INVALID_REQUEST")
            check(True,"old watermark cannot silently start a new subscription")
            h=c.call("session.get")["last_seq"]
            srv.run("inject")
            snap=c.sync(h)
            check(snap["next_after_seq"]==h+1, "commit in snapshot-to-subscription gap replayed")
            first=c.sync(0,1)
            srv.run("inject")
            rest=c.sync(1,through_seq=first["through_seq"])
            live=c.event("message.committed")["message"]
            check([m["seq"] for m in rest["messages"]]==[2,3,4] and live["seq"]==5,"fixed watermark and newer live event")
            with closing(sqlite3.connect(srv.db)) as lock:
                lock.execute("BEGIN IMMEDIATE")
                c.call("send",send_body("lock fixture"),err="STORE_UNAVAILABLE")
                lock.rollback()
            check(c.sync(5)["messages"]==[] and not c.events, "database lock causes no commit or publish")
        srv.stop()
        prior=database(srv)
        srv.start("--fixtures")
        with Client(srv) as c:
            check(c.call("send",body,key)["state"]=="COMMITTED" and database(srv)==prior, "restart idempotency and stable ledger")
            check(c.call("preferences.get")==p,"preferences restored")
            srv.run("inject")
            check([m["seq"] for m in c.sync(5)["messages"]]==[6],"offline incremental replay")
        srv.stop()

def load():
    with Server() as srv:
        srv.start("--fixtures","--delay-ms","10","--response","alternate")
        def submit(i):
            with Client(srv) as c:
                return c.call("send",send_body(str(i)))["operation_id"]
        with ThreadPoolExecutor(max_workers=6) as pool:
            keys=list(pool.map(submit,range(12)))
        wait_for(lambda: database(srv)["messages"]==24)
        rows=database(srv)["rows"]
        check(set(keys)=={r[3] for r in rows} and [r[3] for r in rows if r[2]=="USER"]==[r[3] for r in rows if r[2]=="REACTIVE"], "concurrent disconnected senders, FIFO replies")
        with Client(srv) as slow, Client(srv) as fast:
            slow.sync(24)
            slow.s.setsockopt(socket.SOL_SOCKET,socket.SO_RCVBUF,1024)
            before=time.monotonic()
            for _ in range(42):
                fast.call("send",send_body("x"*65536))
            wait_for(lambda:srv.state()["clients"]==1)
            check(time.monotonic()-before<7 and fast.call("status.get")["state"]=="READY","slow reader dropped, healthy client responsive")
            page=fast.sync(24)
            check(page["more"] and len(page["messages"])<42, "real 1 MiB adaptive page")
            wait_for(lambda:database(srv)["messages"]==108)
        srv.stop()
        check(database(srv)["high"]==108,"integrity and journal after load")
    with Server() as srv:
        srv.start("--delay-ms","100")
        with Client(srv) as c, closing(sqlite3.connect(srv.db)) as lock:
            c.sync()
            key=c.call("send",send_body("temporary contention"))["operation_id"]
            c.event("message.committed")
            for _ in range(4):
                c.event("stream.delta")
            lock.execute("BEGIN IMMEDIATE")
            time.sleep(.31)
            lock.rollback()
            check(c.event("message.committed")["message"]["cause_id"]==key and database(srv)["messages"]==2,
                  "temporary reply commit lock recovers once without disconnect")
    for choice,code in [("cancel","TEST_CANCELLED"),("fail","MODEL_FAILED")]:
        with Server() as srv:
            srv.start("--fixtures","--delay-ms","20","--response",choice)
            with Client(srv) as c:
                c.sync()
                op=c.call("send",send_body("failure"))
                c.event("message.committed")
                c.event("stream.delta")
                check(c.event("message.failed")["code"]==code and database(srv)["messages"]==1, choice+" retains USER only")
            srv.stop()
            srv.start()
            with Client(srv) as c:
                check(c.call("operation.get",{"operation_id":op["operation_id"]})["code"]==code, choice+" failure persisted")
    with Server() as srv:
        srv.start("--delay-ms","400")
        with Client(srv) as c:
            c.sync()
            key=c.call("send",send_body("mid generation"))["operation_id"]
            c.event("message.committed")
            c.event("stream.delta")
            srv.p.kill()
            srv.p.wait(4)
        srv.start()
        with Client(srv) as c:
            check(c.call("operation.get",{"operation_id":key})["code"]=="TEST_INTERRUPTED" and len(c.sync()["messages"])==1,"crash mid-generation, no false reply")
    with Server() as srv:
        srv.start("--fixtures","--crash-after-commit")
        key=uid()
        with Client(srv) as c:
            c.sync()
            c.s.sendall(line(frame("send",send_body("crash"),key)))
            check(not c.reader.read(1) and srv.p.wait(4)==86 and database(srv)["high"]==1, "exit 86 after commit before response or broadcast")
        srv.start()
        with Client(srv) as c:
            check(c.call("send",send_body("crash"),key)["code"]=="TEST_INTERRUPTED" and len(c.sync()["messages"])==1, "recovered outbox, no duplicate retry")
        srv.stop()

if __name__ == "__main__":
    os.umask(0o077)
    lifecycle()
    protocol()
    load()
    print("IPC TOTAL",count,"PASS")
