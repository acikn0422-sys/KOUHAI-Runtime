"""Run the signed NSWindow proofs. Reap each Desktop PID before asserting offline delivery."""
import json, os, signal, subprocess, sys, time
from pathlib import Path
from ipc import Server, Client, uid, database, send_body, wait_for

out = Path(sys.argv[1]).resolve().parents[2]
os.umask(0o077)
def proof(local):
    name = "KOUHAI Local Proof" if local else "KOUHAI Proof"
    return out / (name+".app") / "Contents/MacOS/KouhaiDesktop"

def run_mock():
    profile = uid().upper()
    folder = Path("/private/tmp/kouhai-proof-"+profile)
    print("Mock proof",folder,flush=True)
    total = 0
    for name, extra in [("session",[]),("restart",["--resume"])]:
        subprocess.run([proof(False),"--profile="+profile,*extra],check=True,timeout=50)
        log=(folder/(name+".log")).read_text()
        print(log,flush=True)
        assert "FAIL" not in log and "PENDING" not in log
        total += sum(x.startswith("PASS ") for x in log.splitlines())
    assert total==23
    print("MOCK NATIVE TOTAL",total,"PASS")

def local():
    profile = uid().upper()
    folder = Path("/private/tmp/kouhai-proof-"+profile)
    root = Path("/private/tmp/kouhai-rt-"+profile)
    root.mkdir(mode=0o700)
    print("Local proof",folder,"runtime",root,flush=True)
    tests = 0
    def data(label):
        return json.loads((folder/(label+".json")).read_text())
    def snapshot(label):
        d=database(srv)
        print("DB",label,"messages",d["messages"],"journal high",d["high"],flush=True)
        (folder/(label+"-db.json")).write_text(json.dumps(d,indent=2))
        return d
    def compare(label,db):
        ui=data(label)
        assert ui["session"]==db["session"]=="main" and ui["cursor"]==db["messages"]
        assert ui["ids"]==[r[1] for r in db["rows"]] and ui["origins"]==[r[2] for r in db["rows"]]
        assert ui["seq"]==list(range(1,ui["cursor"]+1))
        assert set(ui["modes"])<= {"DRY_RUN"}
        return ui
    def stage(name,callback=None):
        nonlocal tests
        proc=subprocess.Popen([proof(True),"--profile="+profile,"--stage="+name])
        print("DESKTOP START",name,proc.pid,flush=True)
        def marker(label,seconds=10):
            def ready():
                if proc.poll() is not None:
                    raise RuntimeError(f"premature exit {proc.returncode}")
                return (folder/(label+".json")).is_file()
            wait_for(ready,seconds)
        try:
            if callback:
                marker(name+"-start")
                callback(marker)
            rc=proc.wait(25)
            assert rc==0
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
        print("DESKTOP REAPED",name,proc.pid,"exit",rc,flush=True)
        log=(folder/(name+".log")).read_text()
        assert "FAIL" not in log
        tests+=sum(x.startswith("PASS ") for x in log.splitlines())
        wait_for(lambda:srv.state()["clients"]==0)
        print("RUNTIME ALIVE",json.dumps(srv.state()),flush=True)
        assert srv.p.poll() is None and srv.p.pid==srv.state()["pid"]
        result=snapshot(name)
        assert compare(name+"-end",result)["pid"]==proc.pid
        return result

    with Server(root) as srv:
        initial=srv.start("--fixtures")
        print("START",json.dumps(initial),flush=True)
        a=stage("A")
        assert a["messages"]==2 and a["rows"][0][3]==a["rows"][1][3]
        assert stage("A2")==a
        compare("A2-start",a)
        assert data("A-end")["pid"]!=data("A2-start")["pid"]
        print("SCENARIO A PASS / Desktop exited, same independent PID and restored IDs",flush=True)
        before=srv.state()
        assert before["pid"]==initial["pid"] and before["clients"]==0
        injected=json.loads(srv.run("inject"))
        assert injected["clients"]==0
        b0=snapshot("B-before-launch")
        assert b0["messages"]==3 and b0["rows"][-1][2]=="PROACTIVE" and b0["high"]==a["high"]+1
        print("INJECT WHILE EXITED",json.dumps(injected),flush=True)
        b=stage("B")
        compare("B-start",b0)
        assert b["messages"]==5 and b["rows"][:3]==b0["rows"]
        print("SCENARIO B PASS / persisted offline, delivered exactly once, continued on main",flush=True)
        def restart(marker):
            pre=snapshot("C-before-stop")
            assert pre==b
            srv.stop()
            marker("C-disconnected")
            current=srv.start("--fixtures")
            assert current["instance_id"]!=initial["instance_id"] and current["session"]["created_at"]==initial["session"]["created_at"]
            assert snapshot("C-after-restart")==pre
            with Client(srv) as c:
                op=c.call("send",send_body("你好，小春。\n这是独立运行测试。"),a["rows"][0][3])
                assert op["state"]=="COMMITTED" and op["reply_id"]==a["rows"][1][1]
                assert snapshot("C-idempotent")==pre
        c=stage("C",restart)
        compare("C-reconnected",b)
        assert c["messages"]==7 and c["rows"][:5]==b["rows"]
        print("SCENARIO C PASS / journal, IDs, creation time, idempotency, continuation",flush=True)
        srv.stop()
        srv.start("--fixtures","--crash-after-commit")
        def crash(marker):
            assert srv.p.wait(9)==86
            marker("D-disconnected")
            after=snapshot("D-before-restart")
            assert after["messages"]==8 and after["high"]==c["high"]+1
            assert data("D-disconnected")["pending"]==after["rows"][-1][3]
            print("FAULT EXIT 86, client cursor",data("D-disconnected")["cursor"],"DB last",after["messages"],flush=True)
            srv.start()
        d=stage("D",crash)
        assert d["messages"]==8 and d["rows"][:7]==c["rows"]
        with Client(srv) as client:
            assert client.call("operation.get",{"operation_id":d["rows"][-1][3]})["code"]=="TEST_INTERRUPTED"
        print("SCENARIO D PASS / committed, pre-broadcast exit, interrupted, once",flush=True)
        def timeout(marker):
            srv.p.send_signal(signal.SIGSTOP)
            try:
                (folder/"suspended").touch()
                marker("timeout-disconnected",12)
            finally:
                srv.p.send_signal(signal.SIGCONT)
        final=stage("timeout",timeout)
        assert final["rows"][8][3]==data("timeout-disconnected")["pending"] and final["messages"]==10
        print("TIMEOUT PASS / same ID, no duplicate",flush=True)
        srv.stop()
        srv.start("--fixtures")
        def push(marker):
            assert srv.state()["clients"]==1
            assert json.loads(srv.run("inject"))["process"]=="INJECTED"
        live=stage("live",push)
        assert live["messages"]==11 and live["rows"][:10]==final["rows"]
        print("LIVE PUSH PASS / connected subscriber, no send",flush=True)
        srv.stop()
        print("Local proof STOPPED",srv.p.pid,flush=True)
    print("LOCAL NATIVE TOTAL",tests,"PASS",flush=True)

if __name__=="__main__":
    if "--local-only" not in sys.argv:
        run_mock()
    if "--mock-only" not in sys.argv:
        local()
