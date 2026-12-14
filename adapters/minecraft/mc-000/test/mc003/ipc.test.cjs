'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict'),{PassThrough,Writable}=require('node:stream')
const {IpcServer}=require('../../dist/ipc.js'),{worldConfig}=require('../../dist/world-config.js')
const {actionBot}=require('./actions-fixture.cjs'),{request,turn}=require('../mc001/fixtures.cjs')
function fixture(t){
 const input=new PassThrough(),frames=[],bots=[];const cfg=worldConfig({capabilities:['world.interact','container.inspect'],regions:[{dimension:'overworld',min:{x:-5,y:60,z:-5},max:{x:10,y:70,z:10}}]})
 const output=new Writable({write(c,_e,done){frames.push(JSON.parse(c.toString()));done()}})
 const server=new IpcServer(input,output,()=>{const f=actionBot('lever');bots.push(f.bot);return f.bot},undefined,undefined,()=>({move(){},follow(){},look:async()=>{},stop(){},close(){}}),cfg)
 t.after(()=>server.close());let seq=0
 const send=(method,params={},id=`r${++seq}`)=>{input.write(JSON.stringify(request(id,method,params))+'\n');return id}
 const result=id=>frames.find(f=>f.kind==='response'&&f.request_id===id)
 const call=async(method,params={},id)=>{const r=send(method,params,id);await turn();return result(r)}
 const connect=async(known=true)=>{const id=send('connect',{port:1234,test_world:true,permission:'Companion',capabilities:['world.interact','container.inspect']});const b=bots.at(-1)
 if(known)b._client.emit('window_items',{windowId:0,items:Array(46).fill(null)});b.ready();await turn();assert.equal(result(id).ok,true);return server.manager.sessionId}
 return {input,frames,bots,server,send,call,result,connect}
}
test('E: IPC acceptance/correlation, unknown inventory, emergency bypass of flood and late callback fence',async t=>{
 const f=fixture(t),session_id=await f.connect(false),bot=f.bots[0]
 assert.equal((await f.call('get_inventory')).error.code,'NOT_READY')
 bot._client.emit('window_items',{windowId:0,items:Array(46).fill(null)})
 const ref=(await f.call('get_block',{x:2,y:65,z:0})).result;let resume;bot.beforePacket=()=>new Promise(r=>resume=r)
 const a=await f.call('interact_block',{session_id,object_id:ref.object_id},'accept');assert.equal(a.result.completed,false)
 assert.ok(f.frames.findIndex(x=>x.request_id==='accept')<f.frames.findIndex(x=>x.event==='interaction_started'))
 for(let i=0;i<150;i++)f.send('get_status',{},`flood-${i}`)
 const stop=await f.call('stop_interaction',{emergency:true});assert.equal(stop.ok,true);assert.equal(stop.result.stopped,true)
 resume();await turn();assert.equal(bot.packets.length,0)
 const done=f.frames.filter(x=>x.event==='interaction_finished');assert.equal(done.length,1);assert.equal(done[0].data.origin_request_id,'accept');assert.equal(done[0].data.state,'CANCELLED')
 assert.ok(f.frames.some(x=>x.error?.code==='RATE_LIMITED'));assert.ok(done[0].event_id);assert.equal(done[0].session_id,session_id)
})
test('E: manager closes scans/actions/references on disconnect; reconnect and dimension roundtrip isolate IDs',async t=>{
 const f=fixture(t),session_id=await f.connect(),bot=f.bots[0],ref=(await f.call('get_block',{x:2,y:65,z:0})).result
 const a=await f.call('interact_block',{session_id,object_id:ref.object_id});assert.equal(a.ok,true)
 await f.call('disconnect');assert.equal(f.frames.filter(x=>x.event==='interaction_finished').length,1)
 assert.deepEqual(bot.eventNames(),['error']);assert.equal(bot._client.listenerCount('window_items'),0)
 const current=await f.connect();assert.notEqual(current,session_id)
 assert.equal((await f.call('resolve_object',{object_id:ref.object_id})).error.code,'OBJECT_STALE')
 const next=(await f.call('get_block',{x:2,y:65,z:0})).result,b=f.bots[1]
 b.game.dimension='the_nether';b.emit('game');b.emit('forcedMove');b.emit('spawn');b.game.dimension='overworld';b.emit('game');b.emit('forcedMove');b.emit('spawn')
 assert.equal((await f.call('resolve_object',{object_id:next.object_id})).error.code,'OBJECT_STALE')
 assert.equal((await f.call('interact_block',{session_id,object_id:next.object_id})).error.code,'CONFLICT')
})
test('E: emergency movement stop also cancels interaction; task contention preserves owner',async t=>{
 const f=fixture(t),session_id=await f.connect(),ref=(await f.call('get_block',{x:2,y:65,z:0})).result
 const a=await f.call('interact_block',{session_id,object_id:ref.object_id});assert.equal(a.ok,true)
 assert.equal((await f.call('move_to',{session_id,x:5,y:64,z:0})).error.code,'BUSY')
 assert.equal((await f.call('stop_movement',{emergency:true})).ok,true)
 assert.equal(f.frames.find(x=>x.event==='interaction_finished').data.state,'CANCELLED')
 const nav=await f.call('move_to',{session_id,x:5,y:64,z:0});assert.equal(nav.ok,true)
 assert.equal((await f.call('inspect_container',{session_id,object_id:ref.object_id})).error.code,'BUSY')
 await f.call('stop_interaction',{emergency:true});assert.equal((await f.call('get_navigation_status')).result.active_task,null)
})
test('E: repeated request ID cannot repeat a side effect; unknown params and unsupported methods reject',async t=>{
 const f=fixture(t),session_id=await f.connect(),ref=(await f.call('get_block',{x:2,y:65,z:0})).result
 f.send('interact_block',{session_id,object_id:ref.object_id},'once');await turn();f.send('interact_block',{session_id,object_id:ref.object_id},'once');await turn()
 assert.equal(f.frames.filter(v=>v.request_id==='once').at(-1).error.code,'DUPLICATE_REQUEST_ID');assert.equal(f.bots[0].packets.length,1)
 for(const [method,params] of [['get_block',{x:1.5,y:64,z:0}],['get_entities',{count:999}],['find_blocks',{name:'stone',maxRadius:999}],['interact_block',{session_id,object_id:ref.object_id,auto_approach:true}]])assert.equal((await f.call(method,params)).error.code,'INVALID_PARAMS')
})
