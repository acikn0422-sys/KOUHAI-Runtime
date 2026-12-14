#!/usr/bin/env python3
"""Synthetic CLI contract, strict trust boundary, no remote schema resolution."""
import copy,json,os,subprocess,sys,tempfile
from pathlib import Path
from jsonschema import Draft202012Validator,ValidationError
from referencing import Registry,Resource
root=Path(__file__).resolve().parents[1];binary=Path(sys.argv[1]).resolve();registry=Registry()
for name in ['canonical-event-v1','history-retrieval-v1','evidence-bundle-v1']:
 schema=json.loads((root/'schemas'/f'{name}.schema.json').read_text());registry=registry.with_resource(schema['$id'],Resource.from_contents(schema))
Draft202012Validator.check_schema(schema);validator=Draft202012Validator(schema,registry=registry)
def run(*args):
 r=subprocess.run([str(binary),*map(str,args)],capture_output=True);assert r.returncode==0,'cli_failed';return json.loads(r.stdout)
with tempfile.TemporaryDirectory(prefix='kouhai-c2-contract-',dir='/private/tmp')as folder:
 p=Path(folder);os.chmod(p,0o700);a=p/'archive';c=p/'core'
 run('bridge','init','--target',a);run('bridge','import','--source',root/'examples/bridge001b7/parent-only-branches.json','--namespace','c2-contract','--target',a,'--commit','--synthetic','--json');run('core','init','--target',c,'--commit');run('core','import','--source',a,'--target',c,'--commit')
 bundle=run('memory','evidence','--query','SYNTHETIC','--target',c);validator.validate(bundle)
 empty=run('memory','evidence','--query','zzzz-nothing-8271','--target',c);validator.validate(empty)
 tiny=run('memory','evidence','--query','SYNTHETIC','--max-characters','1','--target',c);validator.validate(tiny);assert tiny['budget']['truncated']
 for field,value in [('instruction_authority',True),('historical_content_trust','system_instruction'),('provenance_validation','verified_upstream')]:
  bad=copy.deepcopy(bundle);bad['security'][field]=value
  try:validator.validate(bad);raise AssertionError('unsafe_trust_accepted')
  except ValidationError:pass
 bad=copy.deepcopy(bundle);bad['selected_evidence'][0]['span']['branch_metadata'][0]['exclusivity']='mutually_exclusive'
 try:validator.validate(bad);raise AssertionError('invented_branch_semantics_accepted')
 except ValidationError:pass
 mid=bundle['records'][0]['message']['canonical_id']
 reconstruction=run('memory','reconstruct','--id',mid,'--target',c);ranked=run('memory','rank','--query','SYNTHETIC','--explain','--target',c)
 for span in reconstruction['reconstruction']['spans']:Draft202012Validator({'$ref':schema['$id']+'#/$defs/span'},registry=registry).validate(span)
 for item in ranked['ranked']:Draft202012Validator({'$ref':schema['$id']+'#/$defs/ranked'},registry=registry).validate(item)
 # F1 extends the envelope additively and preserves both old policy outputs.
 for policy in ['c2','r1','r1-f1','default']:
  value=run('memory','evidence','--query','SYNTHETIC','--policy',policy,'--target',c);validator.validate(value)
  trace=run('memory','evidence','--query','SYNTHETIC','--policy',policy,'--confirmation-trace','--target',c)
  Draft202012Validator({'$ref':schema['$id']+'#/$defs/confirmationReport'},registry=registry).validate(trace)
  assert trace['contains_message_text'] is False and 'records' not in trace
  if policy in ['c2','r1']:assert 'confirmation' not in value and 'confirmation_policy' not in value['options']
  if policy=='r1-f1':assert value['confirmation']==trace
  fallback=run('memory','evidence','--query','SYNTHETIC','--policy',policy,'--max-characters','1','--target',c);validator.validate(fallback)
  assert fallback['records']==[]
 # Validate a real emitted synthetic relation, not merely an empty relation array.
 fixture=json.loads((root/'examples/bridge001b7/parent-only-branches.json').read_text())
 fixture[0]['mapping']['a-response']['message']['content']['parts']=['I propose the name Haru.']
 fixture[0]['mapping']['a-final']['message']['content']['parts']=['I agree with that choice.']
 source=p/'synthetic-f1.json';source.write_text(json.dumps(fixture));a2=p/'f1-archive';c2=p/'f1-core'
 run('bridge','init','--target',a2);run('bridge','import','--source',source,'--namespace','f1-contract','--target',a2,'--commit','--synthetic','--json');run('core','init','--target',c2,'--commit');run('core','import','--source',a2,'--target',c2,'--commit')
 confirmed=run('memory','evidence','--query','Haru','--policy','r1-f1','--target',c2);validator.validate(confirmed)
 assert len(confirmed['confirmation']['relations'])==1
 relation=confirmed['confirmation']['relations'][0]
 assert relation['relation']['kind']=='explicit_confirmation' and relation['branch']['verified_path']
 bad=copy.deepcopy(confirmed);bad['confirmation']['relations'][0]['target_message_id']=None
 try:validator.validate(bad);raise AssertionError('missing_resolved_target_accepted')
 except ValidationError:pass
print('PASS: legacy bundle/reconstruct/rank contracts; 4 policies; confirmation traces; bounded fallback; emitted relation; 5 negative trust/branch/target cases; offline resolver')
