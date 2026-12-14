#!/usr/bin/env python3
"""Versioned shape contracts. Shape validation is NOT a source/authority proof."""
import json
from pathlib import Path
S={'type':'string'}; N={'type':'integer','minimum':0}; B={'type':'boolean'}; ID={'type':'string','pattern':'^[0-9a-f]{64}$'}
def obj(p):return {'type':'object','properties':p,'required':list(p),'additionalProperties':False}
def arr(x):return {'type':'array','items':x}
def enum(*xs):return {'enum':list(xs)}
def ref(x):return {'$ref':'#/$defs/'+x}
def nullable(x):return {'anyOf':[x,{'type':'null'}]}
def c1(x):return {'$ref':'urn:kouhai:history:retrieval:v1#/$defs/'+x}
def c2(x):return {'$ref':'urn:kouhai:evidence:bundle:v1#/$defs/'+x}
d={}
d['status']=enum('complete','partial','insufficient_budget','unsupported_tokenizer','invalid_model_profile')
d['trust']=enum('trusted_control_plane','current_conversation','retrieved_historical_evidence','derived_metadata','model_generated_output')
d['message']=obj(dict(role=enum('system','developer','user','assistant'),trust=ref('trust'),content=S))
d['message']['allOf']=[{'if':{'properties':{'trust':{'const':trust}}},'then':{'properties':{'role':enum(*roles)}}} for trust,roles in [('trusted_control_plane',['system','developer']),('current_conversation',['user','assistant']),('retrieved_historical_evidence',['user'])]]
d['message']['properties']['trust']=enum('trusted_control_plane','current_conversation','retrieved_historical_evidence')
d['profile']=obj(dict(provider=S,model=S,synthetic=B,max_context_tokens=N,max_output_tokens=N,tokenizer=S,tokenizer_version=S,serialization=S,safety_margin=N,capabilities=obj(dict(system=B,developer=B,tools=B)),overhead=obj(dict(request_tokens=N,per_message_tokens=N,tool_metadata_reservation=N,exact_known_serialization=B))))
d['budget']=obj(dict(accuracy=enum('EXACT_FOR_KNOWN_SERIALIZATION','CONSERVATIVE_ESTIMATE','UNSUPPORTED'),tokenizer=S,tokenizer_version=S,serialization=S,categories=obj({k:N for k in ['trusted_instructions','current_user','recent_conversation','retrieved_evidence','source_metadata','message_serialization']}),**{k:N for k in ['input_tokens','input_limit','reserved_output','required_overhead','safety_margin','total_reserved','context_window']},safe=B,scope=S))
d['coverage']=obj(dict(selected_records=N,included_records=N,included_canonical_ids=arr(ID),omitted_canonical_ids=arr(ID),critical_span_ids=arr(ID),**{k:N for k in ['critical_spans_retained','included_relations','omitted_relations','included_anchors','total_anchors']}))
d['requiredRelation']=obj(dict(kind=enum('explicit_confirmation','delegated_decision','positive_acknowledgment','explicit_rejection','explicit_correction'),source_canonical_id=nullable(ID),target_canonical_id=nullable(ID)))
d['sufficiency']=obj(dict(status=enum('SUFFICIENT','PARTIAL','INSUFFICIENT','UNKNOWN'),reason_codes=arr(S),missing_evidence_types=arr(S),available_records=N,available_relations={'type':'object','additionalProperties':N},missing_required_ids=arr(ID),unmet_relation_requirements=arr(ref('requiredRelation')),corpus_snapshot=ID,corpus_sync_time_verified={'const':False},corpus_limitation=S,scope=enum('caller_declared_bounded_evidence_requirements','query_coverage_unknown')))
d['range']=obj(dict(block_index=N,utf8_range=nullable({'type':'array','items':N,'minItems':2,'maxItems':2}),state=enum('full_text','reference_or_unknown_not_fetched')))
d['map']=obj(dict(block_id=ID,evidence_id=ID,canonical_id=ID,conversation_id=ID,span_ids=arr(ID),sources=arr(c1('source')),content_ranges=arr(ref('range')),preservation_status=S,content_state=enum('partial_or_nontext','full_available_canonical_text'),node_key=S,branches=arr(obj(dict(span_id=ID,boundaries=arr(c2('branch')))))))
d['omission']=obj(dict(span_id=ID,canonical_ids=arr(ID),evidence_ids=arr(ID),reason=enum('whole_span_omitted_for_budget','record_body_omitted_graph_retained','compilation_unavailable_invalid_model_profile','compilation_unavailable_unsupported_tokenizer')))
d['boundary']=obj(dict(output_trust={'const':'model_generated_output'},context_digest=ID,source_map_digest=ID,allowed_source_block_ids=arr(ID),tool_execution_authorized={'const':False},external_call_authorized={'const':False}))
compiled=obj(dict(schema_version={'const':'kouhai.compiled-context.v1'},policy_version={'const':'kouhai.context-policy.v1'},adapter_contract={'const':'kouhai.runtime-adapter.v1'},evidence_schema={'const':'kouhai.evidence.bundle.v1'},evidence_policy={'const':'r1-f1'},**{k:ID for k in ['request_digest','bundle_request_id','bundle_digest','snapshot_digest','source_map_digest','content_digest']},model_profile=ref('profile'),status=ref('status'),messages=arr(ref('message')),source_map=arr(ref('map')),coverage=ref('coverage'),memory_sufficiency=ref('sufficiency'),token_budget=ref('budget'),required_budget_on_failure=nullable(ref('budget')),omissions=arr(ref('omission')),omitted_recent_turn_indices=arr(N),diagnostics=arr(S),trust_boundary=arr(ref('trust'))))
preview=obj(dict(schema_version={'const':'kouhai.context-preview.v1'},compiled_schema={'const':'kouhai.compiled-context.v1'},adapter_contract={'const':'kouhai.runtime-adapter.v1'},context_policy={'const':'kouhai.context-policy.v1'},evidence_policy={'const':'r1-f1'},**{k:ID for k in ['request_digest','bundle_digest','snapshot_digest','content_digest','source_map_digest']},status=ref('status'),token_budget=ref('budget'),required_budget_on_failure=nullable(ref('budget')),coverage=ref('coverage'),memory_sufficiency=ref('sufficiency'),diagnostics=arr(S),messages=arr(obj(dict(role=enum('system','developer','user','assistant'),trust=ref('trust'),utf8_bytes=N))),omissions=arr(ref('omission')),omitted_recent_turn_indices=arr(N),sources=arr(obj(dict(block_id=ID,canonical_id=ID,evidence_id=ID,span_ids=arr(ID),conversation_id=ID,content_state=S,content_ranges=arr(ref('range')),source_hashes=arr(obj(dict(source_sha256=ID,version_sha256=ID)))))),external_model_called={'const':False},tool_execution_enabled={'const':False},contains_historical_bodies={'const':False}))
preview['properties'].update(adapter_validated=B,response_boundary=ref('boundary'),mock=obj(dict(contract={'const':'kouhai.runtime-adapter.v1'},text=S,boundary=ref('boundary'),model_called={'const':False})))
root=Path(__file__).resolve().parents[1]/'schemas'
for name,schema in [('compiled-context',compiled),('context-preview',preview)]:
 schema.update({'$schema':'https://json-schema.org/draft/2020-12/schema','$id':'urn:kouhai:'+name+':v1','$defs':d})
 (root/(name+'-v1.schema.json')).write_text(json.dumps(schema,indent=2)+'\n')
