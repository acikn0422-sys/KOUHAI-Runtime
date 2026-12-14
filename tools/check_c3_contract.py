#!/usr/bin/env python3
"""Isolated CLI/API JSON contracts and adversarial mutations; no network schema lookup."""
import copy,json,os,subprocess,sys,tempfile
from pathlib import Path
from jsonschema import Draft202012Validator,ValidationError
from referencing import Registry,Resource
root=Path(__file__).resolve().parents[1];binary=Path(sys.argv[1]).resolve();example=Path(sys.argv[2]).resolve()
registry=Registry();schemas={}
for name in ['canonical-event','history-retrieval','evidence-bundle','compiled-context','context-preview']:
 schema=json.loads((root/'schemas'/(name+'-v1.schema.json')).read_text());schemas[name]=schema;Draft202012Validator.check_schema(schema);registry=registry.with_resource(schema['$id'],Resource.from_contents(schema))
validators={k:Draft202012Validator(s,registry=registry) for k,s in schemas.items()}
def run(*args,code=0):
 r=subprocess.run([str(binary),*map(str,args)],capture_output=True);assert r.returncode==code,(args[:2],r.returncode);return json.loads(r.stdout if code==0 else r.stderr)
def reject(v,schema):
 try:validators[schema].validate(v)
 except ValidationError:return
 raise AssertionError('unsafe contract accepted')
with tempfile.TemporaryDirectory(prefix='kouhai-c3-contract-',dir='/private/tmp') as folder:
 p=Path(folder);os.chmod(p,0o700);a=p/'archive';c=p/'core'
 run('bridge','init','--target',a);run('bridge','import','--source',root/'examples/bridge001b7/parent-only-branches.json','--namespace','c3-contract','--target',a,'--commit','--synthetic','--json');run('core','init','--target',c,'--commit');run('core','import','--source',a,'--target',c,'--commit')
 outputs=[]
 for profile in ['test-8k','test-32k','test-128k']:
  v=run('memory','compile-context','--query','SYNTHETIC','--target',c,'--model-profile',profile,'--dry-run','--show-sources','--mock');validators['context-preview'].validate(v);outputs.append(v)
 empty=run('memory','compile-context','--query','SYNTHETIC-ZERO-ABSENT','--target',c,'--model-profile','test-128k');validators['context-preview'].validate(empty);assert empty['memory_sufficiency']['status']=='INSUFFICIENT'
 r=subprocess.run([str(example),str(c)],capture_output=True);assert r.returncode==0,r.stderr.decode();full=json.loads(r.stdout);validators['compiled-context'].validate(full)
 bad=copy.deepcopy(full);next(m for m in bad['messages'] if m['trust']=='retrieved_historical_evidence')['role']='system';reject(bad,'compiled-context')
 for field,value in [('schema_version','future'),('evidence_policy','c2')]:
  bad=copy.deepcopy(full);bad[field]=value;reject(bad,'compiled-context')
 bad=copy.deepcopy(full);bad['source_map'][0]['canonical_id']='forged';reject(bad,'compiled-context')
 bad=copy.deepcopy(outputs[-1]);bad['external_model_called']=True;reject(bad,'context-preview')
 for extra in [['--policy','c2'],['--format','text'],['--query','duplicate']]:run('memory','compile-context','--query','SYNTHETIC','--target',c,'--model-profile','test-128k',*extra,code=2)
 assert all('content' not in m for v in outputs for m in v['messages'])
print('PASS: 4 body-free C3 CLI envelopes, full synthetic CompiledContext schema, 5 negative schema mutations, 3 CLI errors, empty-evidence insufficiency; no remote resolver')
