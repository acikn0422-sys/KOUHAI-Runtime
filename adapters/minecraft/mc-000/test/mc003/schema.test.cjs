'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict')
const {methods,parseRequest}=require('../../dist/protocol.js'),schema=require('../../protocol/schema-v1.json')
const {request}=require('../mc001/fixtures.cjs')
test('E: v1 schema and runtime methods stay aligned; new envelopes retain strict parsing',()=>{
 assert.deepEqual(schema.$defs.request.properties.method.enum,methods)
 for(const [method,params] of [['get_block',{x:-1,y:64,z:0}],['find_blocks',{name:'chest',count:1}],['get_entities',{}],['get_look_target',{}],['resolve_object',{object_id:'obj-x'}],['get_inventory',{}],['inspect_container',{session_id:'s',object_id:'obj-x'}],['interact_block',{session_id:'s',object_id:'obj-x'}],['get_interaction_status',{}],['stop_interaction',{emergency:true}]]){
  assert.equal(parseRequest(request('r',method,params)).method,method)
  assert.throws(()=>parseRequest(request('r',method,{...params,arbitrary:true})),e=>e.code==='INVALID_PARAMS')
 }
 for(const code of ['CHUNK_NOT_LOADED','OBJECT_NOT_FOUND','OBJECT_STALE','OUT_OF_RANGE','INTERACTION_TIMEOUT','UNSUPPORTED_BLOCK','STATE_UNVERIFIED'])assert.ok(schema.$defs.response.properties.error.properties.code.enum.includes(code))
})
