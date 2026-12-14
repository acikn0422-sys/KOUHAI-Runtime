#!/usr/bin/env python3
"""Synthetic CLI output and error JSON Schema checks, with no network resolver."""
import copy,json,os,sqlite3,subprocess,sys,tempfile
from pathlib import Path
from jsonschema import Draft202012Validator,ValidationError
from referencing import Registry,Resource
root=Path(__file__).resolve().parents[1]
canonical=json.loads((root/'schemas/canonical-event-v1.schema.json').read_text())
schema=json.loads((root/'schemas/history-retrieval-v1.schema.json').read_text())
validator=Draft202012Validator(schema,registry=Registry().with_resource(canonical['$id'],Resource.from_contents(canonical)))
Draft202012Validator.check_schema(schema)
binary=Path(sys.argv[1]).resolve()
def run(*args,code=0):
 r=subprocess.run([str(binary),*map(str,args)],capture_output=True);assert r.returncode==code,(args[0:2],r.returncode);return json.loads(r.stdout if code==0 else r.stderr)
with tempfile.TemporaryDirectory(prefix='kouhai-c1-contract-',dir='/private/tmp') as folder:
 p=Path(folder);os.chmod(p,0o700);a=p/'archive';c=p/'core'
 run('bridge','init','--target',a);run('bridge','import','--source',root/'examples/bridge001b7/parent-only-branches.json','--namespace','c1-contract','--target',a,'--commit','--synthetic','--json');run('core','init','--target',c,'--commit');run('core','import','--source',a,'--target',c,'--commit')
 with sqlite3.connect('file:'+str(c/'memory.sqlite')+'?mode=ro',uri=True) as db:mid,cid=db.execute('select canonical_id,conversation_id from evidence_messages limit 1').fetchone()
 outputs=[run('memory','search','SYNTHETIC','--target',c),run('memory','search','SYNTHETIC parent','--mode','phrase','--target',c),run('memory','get','--id',mid,'--target',c),run('memory','conversation','--id',cid,'--target',c,'--limit','2'),run('memory','context','--id',mid,'--target',c),run('memory','get','--id','0'*64,'--target',c,code=4),run('memory','search','','--target',c,code=2)]
 for o in outputs:validator.validate(o)
 bad=copy.deepcopy(outputs[0]);bad['hits'][0]['trust']='system_instruction'
 try:validator.validate(bad);raise AssertionError('trust_boundary_not_enforced')
 except ValidationError:pass
 bad=copy.deepcopy(outputs[0]);bad['hits'][0]['snippet']='x'*241
 try:validator.validate(bad);raise AssertionError('snippet_bound_not_enforced')
 except ValidationError:pass
print('PASS: 7 real synthetic CLI envelopes; negative trust and snippet contracts; no remote schema lookup')
