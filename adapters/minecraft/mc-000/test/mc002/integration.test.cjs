'use strict'
const {test}=require('node:test')
const assert=require('node:assert/strict')
const {ProcessClient}=require('../mc001/process-client.cjs')
const {protocolWorld}=require('./protocol-fixture.cjs')
const delay=ms=>new Promise(resolve=>setTimeout(resolve,ms))
function child(t){const c=new ProcessClient();t.after(()=>c.child.kill('SIGKILL'));return c}
const terminal=(client,id)=>client.waitFor(f=>f.event==='navigation_finished'&&f.data.task_id===id,15000)

test('E: real 26.1 protocol + in-memory chunks + real client: move, look, dynamic follow, stop and target loss', {timeout:30000},async t=>{
  const world=await protocolWorld(t),client=child(t)
  const connected=await client.request('connect',{port:world.port,test_world:true,permission:'Companion'})
  assert.equal(connected.ok,true,JSON.stringify(connected));const session_id=connected.result.session_id
  const move=await client.request('move_to',{session_id,x:10.5,y:64,z:0.5})
  assert.equal(move.ok,true,JSON.stringify(move));assert.equal(move.result.arrived,false)
  assert.equal((await client.request('move_to',{session_id,x:5,y:64,z:0.5})).error.code,'NAVIGATION_BUSY')
  const arrived=await terminal(client,move.result.task_id)
  assert.equal(arrived.data.state,'SUCCEEDED',JSON.stringify(arrived))
  const position=(await client.request('get_snapshot')).result.self.position
  assert.ok(Math.hypot(position.x-10.5,position.y-64,position.z-0.5)<=1)
  assert.ok(world.positions.some(p=>p.x>9.5),'actual client movement packets')
  const look=await client.request('look_at',{session_id,x:10.5,y:65.6,z:5})
  assert.equal((await terminal(client,look.result.task_id)).data.state,'SUCCEEDED')
  const follow=await client.request('follow_player',{session_id,player:'FixtureNear'})
  assert.equal(follow.ok,true,JSON.stringify(follow));await delay(1500)
  assert.equal((await client.request('get_navigation_status')).result.active_task.task_id,follow.result.task_id)
  world.movePlayer(18.5);await delay(1600)
  const tracking=(await client.request('get_snapshot')).result.self.position
  assert.ok(tracking.x>position.x+2,'dynamic target causes further real client movement')
  assert.equal((await client.request('stop_movement',{session_id,task_id:follow.result.task_id})).ok,true)
  assert.equal((await terminal(client,follow.result.task_id)).data.state,'CANCELLED')
  await delay(400);const stopped=(await client.request('get_snapshot')).result.self.position
  await delay(400);const still=(await client.request('get_snapshot')).result.self.position
  assert.ok(Math.hypot(still.x-stopped.x,still.z-stopped.z)<0.05,'inputs remain off after inertia settles')
  const next=await client.request('follow_player',{session_id,player:'FixtureNear'});world.removePlayer()
  assert.equal((await terminal(client,next.result.task_id)).data.error.code,'TARGET_LOST')
  assert.equal((await client.request('move_to',{session_id,x:200,y:64,z:0})).error.code,'DISTANCE_LIMIT')
  for(const method of ['dig','place_block','attack','activate_block'])assert.equal((await client.request(method)).error.code,'PERMISSION_DENIED')
  await client.request('shutdown');assert.equal((await client.done).code,0)
  assert.deepEqual(client.invalidLines,[]);assert.deepEqual(world.errors,[])
  assert.ok(!world.packets.some(p=>['block_dig','block_place','use_item','use_entity','window_click'].includes(p)),JSON.stringify(world.packets))
  for(const id of [move.result.task_id,look.result.task_id,follow.result.task_id,next.result.task_id])assert.equal(client.frames.filter(f=>f.event==='navigation_finished'&&f.data.task_id===id).length,1)
})

for(const ending of ['disconnect','shutdown','SIGINT','SIGTERM','EOF','kick'])test(`D/E: active real pathfinder task cancels and cleans up on ${ending}`,{timeout:15000},async t=>{
  const world=await protocolWorld(t),client=child(t)
  const connected=await client.request('connect',{port:world.port,test_world:true,permission:'Companion'})
  const nav=await client.request('follow_player',{session_id:connected.result.session_id,player:'FixtureNear'})
  assert.equal(nav.ok,true,JSON.stringify(nav));await client.waitFor(f=>f.event==='navigation_started')
  if(ending==='EOF')client.child.stdin.end()
  else if(ending==='kick')world.clients[0].end('fixture kick')
  else if(ending.startsWith('SIG'))client.child.kill(ending)
  else await client.request(ending)
  const result=await terminal(client,nav.result.task_id)
  assert.ok(['CANCELLED','FAILED'].includes(result.data.state))
  if(ending==='disconnect'||ending==='kick'){
    assert.equal((await client.request('get_navigation_status')).result.active_task,null)
    await client.request('shutdown')
  }
  assert.equal((await client.done).code,0);assert.deepEqual(client.invalidLines,[])
  assert.equal(client.frames.filter(f=>f.event==='navigation_finished').length,1)
})

test('A/E: actual process defaults to Observer; same-session permission escalation and motion are rejected',{timeout:15000},async t=>{
  const world=await protocolWorld(t),client=child(t)
  const connected=await client.request('connect',{port:world.port,test_world:true});const session_id=connected.result.session_id
  assert.equal(connected.result.permission,'Observer')
  for(const [method,params] of [['move_to',{x:10,y:64,z:0}],['look_at',{x:1,y:64,z:1}],['follow_player',{player:'FixtureNear'}]]) {
    assert.equal((await client.request(method,{session_id,...params})).error.code,'PERMISSION_DENIED')
  }
  assert.equal((await client.request('connect',{port:world.port,test_world:true,permission:'Companion'})).error.code,'CONFLICT')
  assert.equal((await client.request('stop_movement',{emergency:true})).ok,true)
  await client.request('shutdown');assert.equal((await client.done).code,0);assert.deepEqual(client.invalidLines,[])
})
