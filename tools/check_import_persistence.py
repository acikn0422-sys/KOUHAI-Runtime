"""Six-round synthetic CLI acceptance. Needs a fault-injection binary and jsonschema.
Never opens a user export or existing target. Temporary archives are always removed.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from jsonschema import Draft202012Validator
from check_canonical_schema import semantic_check

ROOT=Path(__file__).resolve().parents[1]
sha=lambda b:hashlib.sha256(b).hexdigest()
def snapshot(root):
    return {str(p.relative_to(root)):(sha(p.read_bytes()) if p.is_file() else 'directory',p.stat().st_mode,p.stat().st_mtime_ns,p.stat().st_ino) for p in sorted(root.rglob('*'))}
def run(binary,out):
    schema=Draft202012Validator(json.loads((ROOT/'schemas/bridge-import-report-v2.schema.json').read_text()))
    log=[];reports={}
    with tempfile.TemporaryDirectory(prefix='kouhai-b456-e2e-') as temp:
        root=Path(temp).resolve();root.chmod(0o700);target=root/'archive';source=root/'input.json'
        original=(ROOT/'examples/bridge001a/inputs/ordinary.json').read_bytes();source.write_bytes(original)
        def call(label,args,code=0,failpoint=None,report=True):
            env=dict(os.environ);env.pop('KOUHAI_CANONICAL_FAILPOINT',None)
            if failpoint:env['KOUHAI_CANONICAL_FAILPOINT']=failpoint
            argv=[str(binary),'bridge']+list(map(str,args))
            p=subprocess.run(argv,env=env,capture_output=True,text=True)
            log.append({'step':label,'command':['<BINARY>']+[x.replace(str(root),'<TEMP>') for x in argv[1:]],'exit_code':p.returncode,'failpoint':failpoint})
            assert p.returncode==code,(label,p.returncode,p.stdout,p.stderr)
            if report:
                r=json.loads(p.stdout);schema.validate(r);reports[label]=r;return r
        call('init',['init','--target',target],report=False)
        common=['import','--source',source,'--namespace','fixture-account','--target',target,'--synthetic','--json']
        before=snapshot(target)
        r=call('run1-dry',common+['--dry-run']);assert r['final_status']=='dry_run';assert snapshot(target)==before
        expected=r['counts']['canonical_records_produced'];assert expected>0
        r=call('run2-first',common+['--commit']);assert r['counts']['committed_records']==expected
        initial_files=snapshot(target/'canonical-import')
        r=call('run3-repeat',common+['--commit']);assert r['final_status']=='no_op';assert r['counts']['unchanged_records']==expected;assert snapshot(target/'canonical-import')==initial_files
        value=json.loads(original);value[0]['mapping']['u1']['message']['content']['parts']=['PRIVATE_SYNTHETIC_CONFLICT_SENTINEL'];source.write_text(json.dumps(value))
        r=call('run4-conflict',common+['--commit'],code=3);assert r['counts']['conflicts']==1;assert snapshot(target/'canonical-import')==initial_files
        value=json.loads(original);value[0]['id']='independent-second-conversation';source.write_text(json.dumps(value))
        call('run5-crash',common+['--commit'],code=86,failpoint='before_sqlite_commit',report=False)
        # No SQLite connection before recovery: preserve the hot rollback journal for
        # the actual recovery process, rather than recovering it in an inspection query.
        before=snapshot(target)
        r=call('run5-dry-pending',common+['--dry-run'],code=2);assert r['final_status']=='recovery_required';assert snapshot(target)==before
        r=call('run5-recover',['recover','--target',target,'--json']);assert r['final_status']=='recovered'
        before=snapshot(target)
        call('run5-recover-again',['recover','--target',target,'--json']);assert snapshot(target)==before
        call('run6-verify',['verify','--target',target],report=False)
        conn=sqlite3.connect(f'file:{target}/index.sqlite?mode=ro',uri=True)
        assert conn.execute('PRAGMA integrity_check').fetchone()==('ok',)
        assert conn.execute('PRAGMA foreign_key_check').fetchall()==[]
        batches=conn.execute('SELECT batch_id,source_sha,manifest_sha,plan,state,finalized,recovered FROM ci_batches ORDER BY batch_id').fetchall()
        assert len(batches)==2
        checks=[]
        for batch,source_sha,manifest_sha,encoded,state,finalized,recovered in batches:
            assert state=='committed' and finalized==1
            plan=json.loads(encoded);assert sha(encoded.encode())==manifest_sha
            directory=target/'canonical-import'
            assert (directory/f'{batch}.manifest.json').read_bytes()==encoded.encode()
            for ext,digest in plan['files'].items():assert sha((directory/f'{batch}.{ext}').read_bytes())==digest
            canonical=json.loads((directory/f'{batch}.canonical.json').read_text());semantic_check(canonical)
            raw=(directory/f'{batch}.raw').read_bytes();assert sha(raw)==source_sha;assert canonical['source']['raw_utf8'].encode()==raw
            for i,record in enumerate(plan['records']):
                e=canonical['events'][record['event_index']];node=e['nodes'][record['node_index']];m=node['message']['value']
                assert m['identity']['key']==record['canonical_id']
                assert e['identity']['key']==record['conversation_id']
                start,end=m['raw']['byte_range'];assert sha(raw[start:end])==record['version_sha']
                row=conn.execute('SELECT canonical_id,conversation_id,event_index,node_index,version_sha,source_start,source_end FROM ci_observations WHERE batch_id=? AND record_index=?',(batch,i)).fetchone()
                assert row==(record['canonical_id'],record['conversation_id'],record['event_index'],record['node_index'],record['version_sha'],start,end)
                content=conn.execute('SELECT content_sha FROM ci_records WHERE canonical_id=?',(record['canonical_id'],)).fetchone()[0]
                assert content==record['content_sha']
            checks.append({'batch_id':batch,'state':state,'finalized':finalized,'recovered':recovered,'messages':len(plan['records']),'nodes':sum(len(e['nodes']) for e in canonical['events']),'verified_files':len(plan['files'])+1})
        records=conn.execute('SELECT count(*) FROM ci_records').fetchone()[0];observations=conn.execute('SELECT count(*) FROM ci_observations').fetchone()[0]
        assert records==observations==expected*2
        history=conn.execute('SELECT status,report FROM ci_attempts ORDER BY rowid').fetchall()
        for status,encoded in history:
            r=json.loads(encoded);schema.validate(r);assert status==r['final_status'];assert 'PRIVATE_SYNTHETIC_CONFLICT_SENTINEL' not in encoded;assert str(root) not in encoded
        q=conn.execute('SELECT source_sha,raw,details FROM ci_quarantine').fetchall();assert len(q)==1;assert sha(q[0][1])==q[0][0];assert json.loads(q[0][2])['records']
        for p in target.rglob('*'):assert p.stat().st_mode&0o077==0
        assert not list((target/'canonical-import').glob('*.tmp'))
        assert conn.execute('SELECT count(*) FROM snapshots').fetchone()[0]==0
        assert conn.execute('SELECT count(*) FROM entities').fetchone()[0]==0
        conn.close()
        evidence={'schema_version':'kouhai.bridge.integration-evidence.v1','synthetic_only':True,'runs':log,'integrity':checks,'records':records,'observations':observations,'history_statuses':[x[0] for x in history],'quarantine_entries':len(q),'dry_run_unchanged':True,'recovery_repeat_unchanged':True,'legacy_tables_unchanged':True,'temporary_target_removed':False}
    assert not root.exists();evidence['temporary_target_removed']=True
    out.mkdir(parents=True,exist_ok=True)
    for name,r in reports.items():(out/(name+'.json')).write_text(json.dumps(r,ensure_ascii=False,indent=2)+'\n')
    (out/'e2e-evidence.json').write_text(json.dumps(evidence,indent=2)+'\n')
    print(json.dumps(evidence,indent=2))
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--binary',type=Path,required=True);p.add_argument('--output',type=Path,required=True);args=p.parse_args();run(args.binary.resolve(),args.output.resolve())
