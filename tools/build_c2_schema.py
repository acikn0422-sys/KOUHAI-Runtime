#!/usr/bin/env python3
"""Build the explicit, local-reference EvidenceBundle v1 wire schema."""
import json
from pathlib import Path
S={'type':'string'};N={'type':'integer','minimum':0};ID={'type':'string','pattern':'^[0-9a-f]{64}$'};B={'type':'boolean'}
def obj(p):return {'type':'object','properties':p,'required':list(p),'additionalProperties':False}
def arr(x):return {'type':'array','items':x}
def enum(*v):return {'enum':list(v)}
def null(x):return {'anyOf':[x,{'type':'null'}]}
def ref(k):return {'$ref':'#/$defs/'+k}
def c1(k):return {'$ref':'urn:kouhai:history:retrieval:v1#/$defs/'+k}
def canon(k):return {'$ref':'urn:kouhai:canonical:v1#/$defs/'+k}
d={}
d['retrieval']=obj(dict(text=S,mode=enum('literal_terms','literal_phrase'),filter=obj(dict(conversation_id=null(ID),role=null(S),author=null(S),**{'from':null({'type':'number'}),'until':null({'type':'number'})})),limit={'type':'integer','minimum':1,'maximum':100},offset=N))
d['query']=obj(dict(query=S,intent=enum('historical_origin','current_state','general_relevance','unknown'),retrieval=ref('retrieval')))
d['reconstruction']=obj({k:N for k in ['ancestors','descendants','max_depth','max_nodes']})
d['ranking']=obj(dict(version={'const':'kouhai.evidence.ranking.v1'},**{k:N for k in ['lexical_weight','graph_weight','completeness_weight','temporal_weight']}))
d['selection']=obj(dict(version=enum('kouhai.evidence.selection.v1','kouhai.evidence.selection.v2'),**{k:N for k in ['max_spans','max_messages','max_characters','max_expansion_depth','max_per_conversation','max_total_candidates']}))
d['options']=obj(dict(reconstruction=ref('reconstruction'),ranking=ref('ranking'),selection=ref('selection')))
d['candidate']=obj(dict(canonical_id=ID,batch_id=null(ID),retrieval_source=S,strategy_version=S,original_rank={'type':'integer','minimum':1},original_score=null({'type':'number'}),score_semantics=enum('bm25_lower_is_better','uncalibrated','exact_identity')))
d['messageMetadata']=obj(dict(evidence_id=ID,canonical_id=ID,node_key=S,role=enum('system','developer','user','assistant','tool','unknown'),source_kind=enum('user_statement','assistant_statement','tool_statement','source_metadata_or_other_statement'),source_message_time=canon('timestamp'),source_references=arr(c1('source')),preservation_status=S,index_status=S,content_flags=arr(S),character_count=N))
d['edge']=obj(dict(parent=S,child=S,kind={'const':'source_parent_child'},path_semantics=enum('linear_continuation','alternative_branch')))
d['branch']=obj(dict(shared_ancestor=S,child_branches=arr(S),included_children=arr(S),exclusivity={'const':'unknown'},regeneration_or_edit={'const':'unknown'}))
d['relation']=obj(dict(from_evidence=ID,to_evidence=ID,kind=enum('explicit_confirmation','explicit_correction'),method={'const':'verbatim_direct_parent_speech_act_v1'},scope=S))
d['temporal']=obj(dict(earliest_message=null(canon('timestamp')),latest_message=null(canon('timestamp')),missing_message_times=N,event_time={'const':'unknown_not_inferred_from_message_time'},ordering={'const':'graph_topological_sibling_key_order_not_chronology'}))
d['span']=obj(dict(span_id=ID,reconstruction_version={'const':'kouhai.evidence.reconstruction.v1'},snapshot_digest=ID,conversation_id=ID,archive=c1('locator'),anchors=arr(ref('candidate')),reconstruction_options=ref('reconstruction'),nodes=arr(c1('graphNode')),messages=arr(ref('messageMetadata')),relationship_edges=arr(ref('edge')),branch_metadata=arr(ref('branch')),derived_relations=arr(ref('relation')),temporal_range=ref('temporal'),completeness_status=arr(S),diagnostics=arr(c1('diagnostic')),expansion_truncated=B))
d['signals']=obj({k:{'type':'integer','minimum':0,'maximum':1000}for k in ['lexical','graph_coherence','context_completeness','temporal_applicability']})
d['overlap']=obj(dict(other_span_id=ID,shared_evidence_count=N,relationship={'const':'context_overlap_not_duplicate_event'}))
d['ranked']=obj(dict(span=ref('span'),policy_version={'const':'kouhai.evidence.ranking.v1'},relevance_score={'type':'integer','minimum':0,'maximum':1000},signals=ref('signals'),reason_codes=arr(S),uncertainty=arr(S),overlaps=arr(ref('overlap')),source_validation=S,claim_reliability=S,authority=S))
d['record']=obj(dict(evidence_id=ID,message=c1('message')))
d['exclusion']=obj(dict(span_id=ID,anchor_ids=arr(ID),reason=enum('context_already_covered','max_spans','max_per_conversation','max_messages','max_characters')))
d['budget']=obj(dict(**{k:N for k in ['candidate_count','reconstructed_span_count','selected_span_count','selected_message_count','excluded_span_count','duplicate_candidate_count','character_count']},character_measure={'const':'unique_observation_canonical_message_json_unicode_scalars_not_model_tokens'},truncated=B,more_retrieval_candidates=B))
d['security']=obj(dict(historical_content_trust={'const':'untrusted_historical_evidence'},source_data_classification={'const':'private_historical_data'},instruction_authority={'const':False},provenance_validation={'const':'verified_local_source_only'},model_context_authorization={'const':'not_granted_by_evidence_bundle'},derived_metadata_trust={'const':'rebuildable_policy_output_not_historical_fact'}))
s={'$schema':'https://json-schema.org/draft/2020-12/schema','$id':'urn:kouhai:evidence:bundle:v1','title':'EvidenceBundle v1 — immutable source evidence with rebuildable context','$defs':d,**obj(dict(schema_version={'const':'kouhai.evidence.bundle.v1'},request_id=ID,content_digest=ID,snapshot_digest=ID,request=ref('query'),options=ref('options'),effective_retrieval=ref('retrieval'),selected_evidence=arr(ref('ranked')),records=arr(ref('record')),budget=ref('budget'),exclusions=arr(ref('exclusion')),diagnostics=arr(c1('diagnostic')),security=ref('security')))}
# Optional, versioned R1/F1 extensions. Old v1 envelopes remain valid without them.
def optional(target, name, value): target['properties'][name]=value
kinds=enum('explicit_confirmation','delegated_decision','positive_acknowledgment','explicit_rejection','explicit_correction')
d['relationEdge']=obj(dict(parent_node_digest=ID,child_node_digest=ID,relationship={'const':'source_parent_child'},path_semantics=enum('linear_continuation','alternative_branch')))
d['relationBranch']=obj(dict(observation_digest=ID,source_node_digest=ID,target_node_digest=null(ID),verified_path=arr(ref('relationEdge')),cross_branch_risk=B,diagnostic_code=S))
d['classification']=obj(dict(response_type=enum('explicit_confirmation','delegated_decision','positive_acknowledgment','explicit_rejection','correction','possible_confirmation','unresolved'),rule_id=S,reason_code=S))
d['confirmationDecision']=obj(dict(response_canonical_id=ID,response_evidence_id=ID,classification=ref('classification'),candidate_target_ids=arr(ID),resolved_target_id=null(ID),resolution_method=enum('unresolved','verified_direct_parent','bounded_verified_ancestor'),ambiguity=B,resolution_failure_reason=null(S),branch=ref('relationBranch'),proposed_relation_type=null(kinds),emission_status=enum('emitted','unresolved'),supporting_evidence_ids=arr(ID),decision_reason=S,policy_version=enum('kouhai.evidence.confirmation.v1','kouhai.evidence.confirmation.v2')))
d['resolvedRelationEnvelope']=obj(dict(from_evidence=ID,to_evidence=ID,kind=kinds,method=enum('verbatim_direct_parent_speech_act_v1','kouhai.evidence.response_rules.v1'),scope=S))
d['resolvedRelation']=obj(dict(relation=ref('resolvedRelationEnvelope'),source_message_id=ID,target_message_id=ID,supporting_evidence_ids=arr(ID),branch=ref('relationBranch'),rule_id=S,policy_version=enum('kouhai.evidence.confirmation.v1','kouhai.evidence.confirmation.v2'),resolution_status={'const':'resolved'},diagnostic_codes=arr(S)))
d['confirmationReport']=obj(dict(schema_version={'const':'kouhai.evidence.confirmation_trace.v1'},policy_version=enum('kouhai.evidence.confirmation.v1','kouhai.evidence.confirmation.v2'),rule_version=enum('verbatim_direct_parent_speech_act_v1','kouhai.evidence.response_rules.v1'),snapshot_digest=ID,decisions=arr(ref('confirmationDecision')),relations=arr(ref('resolvedRelation')),contains_message_text={'const':False}))
optional(d['options'],'confirmation_policy',{'const':'kouhai.evidence.confirmation.v2'})
optional(s,'confirmation',ref('confirmationReport'))
d['anchorRetention']=obj(dict(canonical_id=ID,original_rank=N,retained=B,reason_code=S))
d['marginalGain']=obj(dict(span_id=ID,new_anchor_ids=arr(ID),**{k:N for k in ['new_supporting_relationships','new_confirmation_relations','new_temporal_observations','new_branch_boundaries','new_messages','new_characters','overlapping_messages']}))
d['selectionReport']=obj(dict(status=S,critical_anchors=arr(ref('anchorRetention')),marginal_gains=arr(ref('marginalGain')),fallback_used=B,fallback_reason=null(S),fallback_policy_version={'const':'kouhai.evidence.c1_bounded_fallback.v1'},original_failure_diagnostics=arr(S),original_exclusions=arr(ref('exclusion')),density_semantics=S))
optional(s,'selection_report',ref('selectionReport'))
d['projection']=obj(dict(policy_version={'const':'kouhai.evidence.critical_support_projection.v1'},original_span_id=ID,included_message_ids=arr(ID),omitted_evidence_ids=arr(ID),omitted_node_key_digests=arr(ID),omitted_relationships=arr(ref('edge')),reason_code=S))
optional(d['span'],'projection',ref('projection'))
(Path(__file__).resolve().parents[1]/'schemas/evidence-bundle-v1.schema.json').write_text(json.dumps(s,indent=2)+'\n')
