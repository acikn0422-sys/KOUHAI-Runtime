"""Isolated Rust processes, native Swift proof driver, synthetic input, redacted receipts only."""
import datetime as dt
import json
import os
import sqlite3
import subprocess
import sys
from contextlib import closing, contextmanager
from pathlib import Path
from ipc import BIN, Client, Server, check, database, raw, send_body, uid, wait_for
import ipc

os.umask(0o077)
out = BIN.parents[2]
proof = out/'KOUHAI Local Proof.app/Contents/MacOS/KouhaiDesktop'
folder = out/('evidence-'+uid())
folder.mkdir()
print("RUN", folder, flush=True)
base = dt.datetime(2026,12,14,1,tzinfo=dt.timezone.utc)
def stamp(minutes):
    return (base+dt.timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")

def rows(sql):
    with closing(sqlite3.connect(srv.db.as_uri()+'?mode=ro',uri=True)) as db:
        db.row_factory=sqlite3.Row
        return [dict(x) for x in db.execute(sql)]

def attempts():
    return rows("SELECT * FROM decision_attempt ORDER BY rowid")

def opportunities():
    return rows("SELECT * FROM opportunity ORDER BY rowid")

def receipts():
    return [json.loads(x['summary']) for x in rows('SELECT summary FROM context_trace ORDER BY rowid')]

def snapshot(name):
    data=dict(db=database(srv), opportunities=opportunities(), attempts=attempts(),contexts=receipts(),
              scheduler=rows("SELECT * FROM scheduler"),directory=str(srv.root),pid=srv.p.pid)
    (folder/(name+'.json')).write_text(json.dumps(data,ensure_ascii=False,indent=2))
    print('SNAPSHOT',name,'main',data['db']['messages'],'opportunities',
          [(o['id'],o['source'],o['state'],o['reason'],o['message_id']) for o in data['opportunities']],flush=True)
    return data

def control(cmd):
    state=srv.state()
    with raw(srv.root/'control.sock') as sock:
        sock.sendall((cmd+' '+state['instance_id']+'\n').encode())
        answer=json.loads(sock.recv(2048))
        assert answer['process']=='CONTROLLED' and answer['real_budget']==0
    print("DEV CLOCK/EVENT",cmd,answer['pid'],answer['clients'],flush=True)

def tick(minutes):
    control("tick="+stamp(minutes))

def observe(outcome,n=1):
    def reached():
        a=attempts()
        return len(a)==n and a[-1]['outcome']==outcome
    wait_for(reached,60)
    return attempts()[-1]

def patch(**changes):
    with Client(srv) as c:
        p=c.call('preferences.get')
        return c.call('preferences.set',dict(expected_revision=p['revision'],patch=changes))

def enable(**changes):
    return patch(**(dict(proactive_enabled=True,max_proactive_model_calls_per_day=5,
                        timezone='Asia/Singapore')|changes))

def start(name='silent',minutes=0,delay=0,fault='',history=False):
    args=['--fixtures','--clock',stamp(minutes),'--decision',name,'--decision-delay-ms',str(delay),'--delay-ms','45']
    if fault:args+=['--decision-fault',fault]
    if history:args+=['--history-b9']
    print('START',srv.root,json.dumps(srv.start(*args)),flush=True)

@contextmanager
def isolated(name,*args,**kw):
    global srv,profile,ui
    profile=uid().upper()
    ui=Path('/private/tmp/kouhai-proof-'+profile)
    root=Path('/private/tmp/kouhai-rt-'+profile)
    root.mkdir(mode=0o700)
    with Server(root) as srv:
        start(*args,**kw)
        try:
            yield
        finally:
            if srv.p.poll() is None:
                srv.stop()
            snapshot(name)
            print('REAPED',srv.p.pid,srv.p.returncode,flush=True)

native_count=0
def window(name,callback=None):
    global native_count
    with (folder/(name+'-'+profile+'.log')).open('w') as f:
        proc=subprocess.Popen([proof,'--profile='+profile,'--stage='+name],stdout=f,stderr=f)
        print('NSWINDOW',name,proc.pid,ui,flush=True)
        try:
            if callback:
                wait_for(lambda:(ui/(name+'-start.json')).is_file(),15)
                callback()
            assert proc.wait(150)==0
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(5)
    log=(ui/(name+'.log')).read_text()
    print(log,flush=True)
    native_count+=sum(x.startswith('PASS ') for x in log.splitlines())
    wait_for(lambda:srv.state()['clients']==0)
    report=json.loads((ui/(name+'-end.json')).read_text())
    assert report['ids']==[r[1] for r in database(srv)['rows']] and report['pid']==proc.pid
    print("DESKTOP EXIT",proc.pid,proc.returncode,"clients=0",flush=True)
    for p in ui.iterdir():
        if p.name.startswith(name+'-') and p.suffix in ('.png','.json'):
            (folder/(profile+'-'+p.name)).write_bytes(p.read_bytes())
    return report

def reactive():
    with isolated('E-F',history=True):
        window('E')
        traces=receipts()
        check([r['recent_seq'] for r in traces]==[[],[1,2],[1,2,3,4]],'E three anchored turns in persisted order')
        check(all(r['canon_spans']==8 and r['budget']>=r['estimate'] and r['trigger']==row[1]
                  for r,row in zip(traces,database(srv)['rows'][::2])),'E pinned Canon, trigger, budget')
        check(len(set(r['context_sha256'] for r in traces))==3 and
              all(r['query_sha256']==r['retrieval']['query_sha256'] for r in traces),'E dynamic query and distinct contexts')
        check(traces[0]['source_map'] and all(s['active'] and len(s['canonical'])==64 for s in traces[0]['source_map']),
              'E verified historical anchors with C3 map')
        check(not traces[-1]['source_map'],'E empty evidence allowed')
        check(all(t['offline']['transport']=='ABSENT' and t['offline']['denied']=='AUTHORIZATION_MISSING'
                  and t['offline']['binding']['source']=='TEST' and t['real_budget']==0 and
                  t['offline']['binding']['context_sha256']==t['context_sha256'] and
                  t['offline']['binding']['request_sha256']!=t['context_sha256'] for t in traces),
              'F dynamic preflight refused before transport for each exact request')
        check(not rows("SELECT id FROM messages WHERE provider!='TEST'"),'F no real response')

def offline():
    with isolated('G','send'):
        window('setup')
        check(srv.state()['clients']==0 and database(srv)['messages']==0,'G Swift process reaped, empty main')
        tick(60)
        a=observe('COMMITTED')
        g=snapshot('G-offline')
        op=g['opportunities'][0]
        check(op['source']=='SCHEDULER' and op['trigger']=='SPONTANEOUS' and a['snapshot']==0 and
              a['gate']==a['final_policy']=='ALLOW' and a['context_sha256'] and a['decision']=='SEND' and
              g['db']['rows'][0][1:4]==(op['message_id'],'PROACTIVE',op['id']) and srv.state()['clients']==0,
              'G independent opportunity, decision, policy and transaction offline')
        check(window('G')['origins']==['PROACTIVE','USER','REACTIVE'],'G recovered once and continued')
    with isolated('H'):
        enable()
        tick(60)
        a=observe('SILENT')
        tick(61)
        check(a['decision']=='SILENT' and a['gate']=='ALLOW' and a['context_sha256'] and
              len(attempts())==1 and opportunities()[0]['notification'] is None and database(srv)['messages']==0,
              'H silence completes without notification, message or immediate retry')
    with isolated('I','defer'):
        enable(max_proactive_model_calls_per_day=2)
        tick(60)
        a=observe('DEFER')
        o=opportunities()[0]
        check(o['eligible']==o['created']+60<o['expires'] and not database(srv)['rows'],'I no deferred text')
        srv.stop()
        start('defer',60)
        check(o==opportunities()[0],'I exact deferred state restored')
        tick(61)
        b=observe('COMPLETE',2)
        check(a['opportunity_id']==b['opportunity_id'] and b['reason']=='DEFER_LIMIT' and b['budget_after']==0
              and a['context_sha256']!=b['context_sha256'] and not database(srv)['rows'],'I second evaluation bounded, paid, recompiled')
        tick(120)
        check(observe('DENIED',3)['reason']=='BUDGET_EXHAUSTED','I no third call')
    with isolated('J','send',delay=2200):
        enable()
        def interrupt():
            tick(60)
            observe('DECIDING')
            (ui/'deciding').touch()
            a=observe('CANCELLED')
            check(a['decision']=='SEND' and a['reason']=='STALE' and a['final_policy']=='DENY','J final stale rejection')
            (ui/'done').touch()
        check(window('J',interrupt)['origins']==['USER','REACTIVE'],'J real composer and normal reply win')
    with isolated('K','send',delay=1900):
        enable()
        def revoke():
            tick(60)
            observe('DECIDING')
            (ui/'deciding').touch()
        window('K',revoke)
        a=observe('CANCELLED')
        check(a['decision']=='SEND' and a['reason']=='DISABLED' and a['budget_after']==4 and not database(srv)['rows'],'K disabled mid-call')
        srv.stop()
        start('send',60)
        with Client(srv) as c:
            check(not c.call('preferences.get')['proactive_enabled'],'K disabled after restart')
    with isolated('L','send',fault='crash'):
        enable()
        with Client(srv) as c:
            c.sync()
            tick(60)
            check(srv.p.wait(12)==87 and not c.reader.read(1),'L crash after commit before broadcast')
        saved=snapshot('L-crashed')
        start('send',60)
        tick(60)
        check(saved['db']==database(srv) and saved['attempts']==attempts() and saved['opportunities']==opportunities(),
              'L identical ledger after restart')
        report=window('L')
        check(report['ids']==[opportunities()[0]['message_id']] and srv.state()['proactive']['deliveries']==1
              and len(attempts())==1,'L one recovered message, count and decision')
    with isolated('online','send'):
        enable()
        check(window('online',lambda:tick(60))['origins']==['PROACTIVE'],'online scheduled event on existing bus')
def pair(text="synthetic follow-up"):
    with Client(srv) as c:
        op=c.call('send',send_body(text))
        wait_for(lambda:c.call('operation.get',dict(operation_id=op['operation_id']))['state']=='COMMITTED',60)
        return op['reply_id']

def policy():
    with isolated('history-proactive','silent',history=True):
        enable()
        reply=pair("编译器")
        tick(60)
        a=observe('SILENT')
        t=receipts()
        check(t[1]['source_map'] and t[1]['source_map']==t[0]['source_map'] and
              t[1]['offline']['binding']['scope']=='Proactive' and t[1]['trigger']==a['opportunity_id'] and
              t[1]['recent_ids'][-1]==reply and t[0]['context_sha256']!=t[1]['context_sha256'],
              'same bound B9 evidence and distinct intent on actual proactive path')
    with isolated('defer-edge','defer'):
        enable(opportunity_interval_minutes=1)
        tick(1)
        check(observe('INVALID')['reason']=='INVALID_DEFER' and not database(srv)['rows'],'defer exactly at expiry rejected')
    with isolated('cross-day','send',minutes=780):
        enable(max_proactive_messages_per_day=1,quiet_hours=dict(start='03:00',end='04:00'))
        tick(840)
        observe('COMMITTED')
        tick(900)
        check(observe('DENIED',2)['reason']=='COOLDOWN','local midnight preserves cooldown')
        tick(1140)
        check(observe('COMMITTED',3)['decision']=='SEND','daily cap reset after midnight and cooldown')
    with isolated('clock-back','send',delay=1700):
        enable()
        tick(60)
        observe('DECIDING')
        tick(59)
        check(observe('CANCELLED')['reason']=='CLOCK_ROLLBACK','clock rollback cancels pending SEND')
    with isolated('default','send'):
        tick(60)
        check(not opportunities() and srv.state()['proactive']['state']=='DISABLED','default off')
        enable(paused=True)
        tick(120)
        check(not attempts() and srv.state()['proactive']['state']=='PAUSED','pause prevents calls')
        patch(paused=False,allow_spontaneous_trigger=False)
        tick(180)
        check(observe('DENIED')['gate']=='TRIGGER_DISABLED','spontaneous disabled')
        patch(allow_spontaneous_trigger=True,max_proactive_model_calls_per_day=0)
        tick(240)
        check(observe('DENIED',2)['gate']=='BUDGET_EXHAUSTED' and not receipts(),'zero budget before assembly')
    with isolated('cooldown','send'):
        enable()
        tick(60)
        observe('COMMITTED')
        tick(120)
        check(observe('DENIED',2)['reason']=='COOLDOWN','cooldown at one hour')
        srv.stop()
        start('send',120)
        tick(240)
        check(observe('DENIED',3)['reason']=='COOLDOWN','cooldown survives restart')
        tick(300)
        check(observe('COMMITTED',4)['decision']=='SEND','cooldown equality')
        tick(540)
        check(observe('DENIED',5)['reason']=='DAILY_LIMIT' and len(receipts())==2,'local daily cap')
        tick(60)
        tick(540)
        check(len(attempts())==5,'clock rollback and duplicate slot')
        tick(2880)
        observe('COMMITTED',6)
        check(len(opportunities())==6 and len(receipts())==3,'two days simulated sleep, one fresh check')
    with isolated('contextual','send'):
        enable()
        msg=pair()
        tick(60)
        a=observe('COMMITTED')
        o=opportunities()[0]
        check(o['trigger']=='CONTEXTUAL' and o['source']=='SCHEDULER' and o['evidence']==msg and
              msg in receipts()[-1]['recent_ids'] and a['snapshot']==2,'contextual from completed turn')
        control('event='+msg)
        check(len(opportunities())==1,'manual duplicate event deduplicated')
        patch(allow_contextual_trigger=False)
        other=pair()
        control('event='+other)
        check(observe('DENIED',2)['gate']=='TRIGGER_DISABLED' and opportunities()[1]['source']=='MANUAL_FIXTURE','contextual disabled and manual origin')
    with isolated('budget-race','silent',delay=1000):
        enable(max_proactive_model_calls_per_day=1)
        one,two=pair('first'),pair('second')
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(max_workers=2) as pool:
            list(pool.map(control,['event='+one,'event='+two]))
        wait_for(lambda:len(attempts())==2 and attempts()[-1]['outcome']=='DENIED',12)
        check([a['outcome'] for a in attempts()]==['SILENT','DENIED'] and srv.state()['proactive']['test_decisions']==1,'concurrent events one atomic reservation')
    with isolated('quiet','send',minutes=779,delay=1700):
        enable()
        tick(839)
        observe('DECIDING')
        tick(840)
        check(observe('CANCELLED')['reason']=='QUIET_HOURS','22:59 to 23:00 final denial')
        tick(1379)
        check(observe('DENIED',2)['gate']=='QUIET_HOURS','07:59 preflight')
        check(not database(srv)['rows'],'no messages on policy denial')
    with isolated('expired','defer'):
        enable()
        tick(60)
        observe('DEFER')
        tick(200)
        observe('DEFER',2)
        check(opportunities()[0]['state']=='EXPIRED' and opportunities()[0]['attempt']==1,'expired defer skipped after sleep')
    with isolated('during-expiry','send',delay=1500):
        enable()
        tick(60)
        observe('DECIDING')
        tick(120)
        wait_for(lambda:attempts()[0]['outcome']=='CANCELLED')
        check(attempts()[0]['reason']=='EXPIRED','expiry while deciding')
        patch(proactive_enabled=False)
    for label,changes,reason in [
        ('pause',dict(paused=True),'PAUSED'),('revision',dict(cooldown_hours=2),'PREFERENCES_CHANGED'),
        ('zone',dict(timezone='Asia/Tokyo'),'TIMEZONE_CHANGED'),
        ('trigger',dict(allow_spontaneous_trigger=False),'TRIGGER_DISABLED')]:
        with isolated(label,'send',delay=1200):
            enable()
            tick(60)
            observe('DECIDING')
            patch(**changes)
            check(observe('CANCELLED')['reason']==reason and not database(srv)['rows'],'final policy '+label)
    with isolated('cancel-running','send',delay=5000):
        enable()
        tick(60)
        observe('DECIDING')
        control('cancel')
        check(observe('CANCELLED')['budget_after']==4 and not database(srv)['rows'],'cancel keeps spent budget')
    with isolated('inflight-restart','send',delay=6000):
        enable(max_proactive_model_calls_per_day=1)
        tick(60)
        observe('DECIDING')
        srv.p.kill()
        srv.p.wait(5)
        start('send',60)
        observe('INTERRUPTED')
        tick(120)
        check(observe('DENIED',2)['reason']=='BUDGET_EXHAUSTED' and not database(srv)['rows'],'crash never refunds call')
    with isolated('rollback','send',fault='rollback'):
        enable()
        with Client(srv) as c:
            c.sync()
            tick(60)
            a=observe('STORE_FAILED')
            c.call('status.get')
            check(not c.events and not database(srv)['rows'] and a['budget_after']==4 and
                  srv.state()['proactive']['deliveries']==0,'SQLite constraint failure rolls back delivery, message and event')
    for name,outcome,reason in [('invalid','INVALID','INVALID_DECISION'),('timeout','PROVIDER_FAILED','REQUEST_TIMEOUT'),
                                ('cancel','CANCELLED','CANCELLED'),('fail','PROVIDER_FAILED','PROVIDER_FAILED'),
                                ('stale','CANCELLED','STALE'),('context','CONTEXT_FAILED','CONTEXT_BUDGET')]:
        with isolated('fail-'+name,'send' if name=='context' else name,fault='context' if name=='context' else ''):
            enable()
            tick(60)
            a=observe(outcome)
            check(a['reason']==reason and not database(srv)['rows'] and (a['reserved_at'] is None)==(name=='context'),'closed '+name)
    for result in ['denied','unknown','failed']:
        with isolated('notification-'+result,'send',fault='notify-'+result):
            enable()
            tick(60)
            observe('COMMITTED')
            srv.stop()
            start('send',60)
            with Client(srv) as c:
                check(opportunities()[0]['notification']=='STUB_'+result.upper() and len(c.sync()['messages'])==1,
                      'stub notification '+result+' recoverable without reissue')
    with isolated('continuous-silence','silent'):
        enable()
        for i in range(3):
            tick(60+1440*i)
            observe('SILENT',i+1)
        check(len(attempts())==3 and not database(srv)['rows'],'three silent days')

if __name__=='__main__':
    if '--policy' not in sys.argv:
        reactive()
        offline()
    if '--native' not in sys.argv:
        policy()
    print('PIPELINE PASS',ipc.count,'NATIVE ASSERTIONS',native_count,flush=True)

