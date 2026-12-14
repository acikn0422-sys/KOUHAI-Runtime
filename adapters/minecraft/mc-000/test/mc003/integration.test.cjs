'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict')
const {mkdtempSync,writeFileSync,rmSync}=require('node:fs'),{tmpdir}=require('node:os'),{join}=require('node:path')
const {ProcessClient}=require('../mc001/process-client.cjs'),{protocolWorld}=require('./protocol-fixture.cjs')
const delay=ms=>new Promise(r=>setTimeout(r,ms))
function child(t){const dir=mkdtempSync(join(tmpdir(),'kouhai-mc003-')),path=join(dir,'config.json')
 writeFileSync(path,JSON.stringify({capabilities:['container.inspect','world.interact'],regions:[{dimension:'overworld',min:{x:-8,y:60,z:-8},max:{x:12,y:70,z:12}}],timeoutMs:1000,actionIntervalMs:100}))
 const prior=process.env.KOUHAI_MC_CONFIG;process.env.KOUHAI_MC_CONFIG=path;const client=new ProcessClient();if(prior===undefined)delete process.env.KOUHAI_MC_CONFIG;else process.env.KOUHAI_MC_CONFIG=prior
 t.after(()=>{client.child.kill('SIGKILL');rmSync(dir,{recursive:true,force:true})});return client}
async function connect(client,world,capabilities=['container.inspect','world.interact']){
 const c=await client.request('connect',{port:world.port,test_world:true,permission:'Companion',capabilities});assert.equal(c.ok,true,JSON.stringify(c));return c.result.session_id}
async function block(c,p){const r=await c.request('get_block',p);assert.equal(r.ok,true,JSON.stringify(r));return r.result}
const terminal=(c,id)=>c.waitFor(f=>f.event==='interaction_finished'&&f.data.task_id===id)

test('E: actual 26.1 codecs/client/chunks: perception, entities, inventory, chest, lever, button and navigation regression',{timeout:25000},async t=>{
 const w=await protocolWorld(t),c=child(t),session_id=await connect(c,w)
 const lever=await block(c,w.lever);assert.equal(lever.name,'lever');assert.deepEqual(lever.position,w.lever)
 assert.equal((await c.request('get_block',{x:1000,y:64,z:0})).error.code,'CHUNK_NOT_LOADED')
 const found=await c.request('find_blocks',{name:'stone',count:2});assert.equal(found.result.results.length,2)
 const entities=await c.request('get_entities');assert.deepEqual(entities.result.results.map(e=>e.type),['PLAYER','MOB','DROPPED_ITEM'])
 const inventory=(await c.request('get_inventory')).result;assert.equal(inventory.slots[9].name,'oak_planks');assert.equal(inventory.slots[9].count,7)
 const chest=await block(c,w.chest),inspect=await c.request('inspect_container',{session_id,object_id:chest.object_id})
 assert.equal(inspect.ok,true,JSON.stringify(inspect));assert.equal(inspect.result.completed,false)
 const contents=(await terminal(c,inspect.result.task_id)).data;assert.equal(contents.state,'COMPLETED',JSON.stringify(contents));assert.equal(contents.result.slots[4].count,12);assert.equal(contents.result.closed,true)
 assert.deepEqual((await c.request('get_inventory')).result.slots,inventory.slots)
 await delay(150)
 for(const p of [w.lever,w.button]){const ref=await block(c,p),a=await c.request('interact_block',{session_id,object_id:ref.object_id});assert.equal(a.ok,true,JSON.stringify(a))
 const done=(await terminal(c,a.result.task_id)).data;assert.equal(done.state,'COMPLETED',JSON.stringify(done));assert.equal(done.result.source,'SERVER_BLOCK_UPDATE');assert.equal(done.action_sent,true)
 assert.equal((await c.request('resolve_object',{object_id:ref.object_id})).error.code,'OBJECT_STALE');await delay(150)}
 const nav=await c.request('move_to',{session_id,x:-2.5,y:64,z:0.5});assert.equal(nav.ok,true,JSON.stringify(nav))
 assert.equal((await c.waitFor(f=>f.event==='navigation_finished'&&f.data.task_id===nav.result.task_id)).data.state,'SUCCEEDED')
 for(const method of ['dig','place_block','attack','transfer','activate_block','use_item'])assert.equal((await c.request(method)).error.code,'PERMISSION_DENIED')
 await c.request('shutdown');assert.equal((await c.done).code,0);assert.deepEqual(c.invalidLines,[]);assert.deepEqual(w.errors,[])
 assert.equal(w.packets.filter(p=>p.name==='block_place').length,3);assert.equal(w.packets.filter(p=>p.name==='close_window').length,1)
 assert.ok(!w.packets.some(p=>['block_dig','use_item','use_entity','window_click'].includes(p.name)))
})
test('E: actual protocol cancellation, late container window, disconnect and new-session object isolation',{timeout:20000},async t=>{
 const w=await protocolWorld(t),c=child(t),session_id=await connect(c,w);w.respond=false
 const ref=await block(c,w.chest),a=await c.request('inspect_container',{session_id,object_id:ref.object_id})
 assert.equal(a.ok,true,JSON.stringify(a));await c.waitFor(f=>f.event==='interaction_progress'&&f.data.state==='VERIFYING')
 assert.equal((await c.request('stop_interaction',{emergency:true})).ok,true)
 assert.equal((await terminal(c,a.result.task_id)).data.state,'CANCELLED')
 w.open();await delay(150);assert.ok(w.packets.some(p=>p.name==='close_window'));assert.equal(c.frames.filter(f=>f.event==='interaction_finished').length,1)
 await c.request('disconnect');const session2=await connect(c,w);assert.notEqual(session2,session_id)
 assert.equal((await c.request('resolve_object',{object_id:ref.object_id})).error.code,'OBJECT_STALE')
 const lever=await block(c,w.lever),b=await c.request('interact_block',{session_id:session2,object_id:lever.object_id,timeout_ms:100});assert.equal(b.ok,true)
 const unverified=(await terminal(c,b.result.task_id)).data;assert.equal(unverified.error.code,'STATE_UNVERIFIED');assert.equal(unverified.verification,'UNVERIFIED')
 await c.request('shutdown');assert.equal((await c.done).code,0);assert.deepEqual(c.invalidLines,[])
})
test('E: actual IPC explicit capability separation and configuration escalation rejection',{timeout:15000},async t=>{
 const w=await protocolWorld(t),c=child(t),session_id=await connect(c,w,['container.inspect'])
 const ref=await block(c,w.lever);assert.equal((await c.request('interact_block',{session_id,object_id:ref.object_id})).error.code,'PERMISSION_DENIED')
 assert.equal((await c.request('connect',{port:w.port,test_world:true,permission:'Companion',capabilities:['world.interact']})).error.code,'CONFLICT')
 assert.equal((await c.request('find_blocks',{name:'stone',radius:1000})).error.code,'INVALID_PARAMS')
 assert.equal((await c.request('interact_block',{session_id,object_id:ref.object_id,test_region:{}})).error.code,'INVALID_PARAMS')
 await c.request('shutdown');assert.equal((await c.done).code,0);assert.ok(!w.packets.some(p=>p.name==='block_place'))
})
