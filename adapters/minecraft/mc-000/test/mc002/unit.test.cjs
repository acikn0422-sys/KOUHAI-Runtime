'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const { PassThrough, Writable } = require('node:stream')
const { NavigationController } = require('../../dist/navigation.js')
const { ConnectionManager } = require('../../dist/connection.js')
const { IpcServer } = require('../../dist/ipc.js')
const { validateNavigation } = require('../../dist/navigation-params.js')
const { StuckDetector } = require('../../dist/stuck-detector.js')
const { parseRequest } = require('../../dist/protocol.js')
const { FakeBot, request, turn } = require('../mc001/fixtures.cjs')
const code = value => e => e.code === value
function fixture(t, permission = 'Companion') {
  let now = 0, ready = true
  const bot = new FakeBot(); bot.ready()
  const notices = [], calls = [], events = []
  let resolveLook, rejectLook
  const driver = {
    move: (...args) => { calls.push(['move', ...args]); notices.push(args.at(-1)) },
    follow: (...args) => { calls.push(['follow', ...args]); notices.push(args.at(-1)) },
    look: () => new Promise((yes, no) => { resolveLook = yes; rejectLook = no }),
    stop: () => calls.push(['stop']), close: () => calls.push(['close'])
  }
  const nav = new NavigationController(bot, 'session', permission, (event, data) => events.push({event, data}),
    () => ready, () => driver, () => now)
  t.after(() => nav.close())
  const params = {session_id:'session', x:8.5,y:64,z:2}
  return {bot, nav, params, calls, notices, events, driver,
    start: (method='move_to', p=params) => nav.start(method,p,'request-1'),
    advance: n => {now+=n;nav.poll()}, setReady: v => {ready=v},
    resolveLook: () => resolveLook(), rejectLook: () => rejectLook(new Error('late')),
    terminal: () => events.filter(e=>e.event==='navigation_finished'),
    target: () => { const e={id:2,uuid:'near',type:'player',username:'Near',isValid:true,position:{x:5,y:64,z:2}}
      bot.players.Near={username:'Near'};bot.entities[2]=e;return e }
  }
}

test('A/B: strict finite navigation parameters, defaults, absolute negative fractions and bounded options', () => {
  const good={session_id:'s',x:-1.75,y:64.5,z:-2.25}
  assert.deepEqual(validateNavigation('move_to',good),{session_id:'s',target:{x:-1.75,y:64.5,z:-2.25},max_distance:64,radius:1,timeout_ms:30000})
  for(const bad of [{x:NaN},{x:Infinity},{x:'1'},{y:undefined},{radius:0},{radius:5},{max_distance:65},{timeout_ms:0},{timeout_ms:100.5},{dimension:'nether'},{replace:true},{session_id:''}]) {
    assert.throws(()=>validateNavigation('move_to',{...good,...bad}),code('INVALID_PARAMS'))
  }
  assert.throws(()=>validateNavigation('look_at',{...good,radius:1}),code('INVALID_PARAMS'))
  assert.equal(validateNavigation('follow_player',{session_id:'s',player:'Near'}).timeout_ms,0)
  for(const player of ['','has space','x'.repeat(17),2]) assert.throws(()=>validateNavigation('follow_player',{session_id:'s',player}),code('INVALID_PARAMS'))
  for(const permission of ['Builder','companion',null]) assert.throws(()=>parseRequest(request('x','connect',{port:1,test_world:true,permission})),code('INVALID_PARAMS'))
  assert.throws(()=>parseRequest(request('x','stop_movement',{task_id:'n'})),code('INVALID_PARAMS'))
  assert.throws(()=>parseRequest(request('x','stop_movement',{emergency:'yes'})),code('INVALID_PARAMS'))
})

test('A: Observer denies all navigation and permission is fixed for a connection', async t => {
  const f=fixture(t,'Observer')
  for(const m of ['move_to','look_at','follow_player']) assert.throws(()=>f.start(m),code('PERMISSION_DENIED'))
  assert.equal(f.nav.stop().stopped,true)
  const bot=new FakeBot(),m=new ConnectionManager(()=>bot)
  t.after(()=>m.shutdown())
  const pending=m.connect(1234,'Companion');bot.ready();await pending
  assert.equal(m.status().permission,'Companion')
  await assert.rejects(async()=>m.connect(1234,'Observer'),code('CONFLICT'))
})

test('B/D: accepted is not arrived, unique task ID, single slot, exact current-distance success and one terminal',async t=>{
  const f=fixture(t),a=f.start()
  assert.equal(a.arrived,false);assert.notEqual(a.task_id,'request-1');assert.equal(f.nav.status().active_task.state,'ACCEPTED')
  assert.throws(()=>f.start('look_at'),code('NAVIGATION_BUSY'))
  await turn();assert.equal(f.calls[0][0],'move')
  f.notices[0]({kind:'path',status:'success'});assert.equal(f.terminal().length,0)
  f.bot.entity.position={x:8.25,y:64,z:2};f.nav.poll()
  assert.equal(f.terminal()[0].data.state,'SUCCEEDED')
  f.notices[0]({kind:'reached'});f.notices[0]({kind:'path',status:'noPath'});f.nav.stop();assert.equal(f.terminal().length,1)
  const snapshot=f.nav.status();snapshot.last_task.target.x=999;assert.equal(f.nav.status().last_task.target.x,8.5)
})

test('B: already within radius succeeds after acceptance without starting pathfinding',async t=>{
  const f=fixture(t);f.start('move_to',{...f.params,x:-1.5});assert.equal(f.terminal().length,0)
  await turn();assert.equal(f.terminal()[0].data.state,'SUCCEEDED');assert.ok(!f.calls.some(c=>c[0]==='move'))
})

test('B: distance, session, readiness, and empty target checks reject before starting',t=>{
  const f=fixture(t)
  assert.throws(()=>f.start('move_to',{...f.params,x:100}),code('DISTANCE_LIMIT'))
  assert.throws(()=>f.start('move_to',{...f.params,session_id:'old'}),code('CONFLICT'))
  assert.throws(()=>f.start('follow_player',{session_id:'session',player:'Missing'}),code('TARGET_LOST'))
  assert.throws(()=>f.start('follow_player',{session_id:'session',player:'Kouhai'}),code('INVALID_PARAMS'))
  f.bot.players.Near={username:'Near'}
  assert.throws(()=>f.start('follow_player',{session_id:'session',player:'Near'}),code('TARGET_LOST'))
  f.setReady(false);assert.throws(()=>f.start(),code('NOT_READY'))
  assert.equal(f.events.length,0)
})

for(const [notice,expected,state] of [
  [{kind:'path',status:'noPath'},'NO_PATH','FAILED'],[{kind:'path',status:'timeout'},'PATH_TIMEOUT','TIMED_OUT'],
  [{kind:'reset',reason:'stuck'},'STUCK','FAILED'],[{kind:'reset',reason:'dig_error'},'SAFETY_VIOLATION','FAILED'],
  [{kind:'error',code:'NAVIGATION_FAILED'},'NAVIGATION_FAILED','FAILED'],[{kind:'reached'},'GOAL_NOT_REACHED','FAILED']]) {
  test(`B/D: ${expected} is terminal exactly once, with no retry`,async t=>{
    const f=fixture(t);f.start();await turn();f.notices[0](notice);f.notices[0](notice)
    assert.equal(f.terminal().length,1);assert.equal(f.terminal()[0].data.error.code,expected);assert.equal(f.terminal()[0].data.state,state)
    f.advance(100000);assert.equal(f.calls.filter(c=>c[0]==='move').length,1)
  })
}

test('B: look_at resolves without movement, and late completion/rejection cannot finish the next task',async t=>{
  const f=fixture(t);f.start('look_at');await turn();f.nav.stop();const next=f.start();await turn()
  f.resolveLook();await turn();assert.equal(f.nav.status().active_task.task_id,next.task_id);assert.equal(f.terminal().length,1)
  f.nav.stop();f.start('look_at');await turn();f.rejectLook();await turn()
  assert.equal(f.terminal().at(-1).data.error.code,'NAVIGATION_FAILED')
  f.start('look_at');await turn();f.resolveLook();await turn();assert.equal(f.terminal().at(-1).data.state,'SUCCEEDED')
})

test('C: dynamic follow remains active through goal_reached and long healthy holding, then follows again',async t=>{
  const f=fixture(t),target=f.target();target.position={...f.bot.entity.position}
  f.start('follow_player',{session_id:'session',player:'Near'});await turn()
  assert.equal(f.calls[0][0],'follow');f.notices[0]({kind:'reached'});f.advance(100000)
  assert.equal(f.nav.status().active_task.phase,'holding');assert.equal(f.terminal().length,0)
  target.position.x+=10;f.nav.poll();assert.equal(f.nav.status().active_task.phase,'following')
  f.nav.stop();assert.equal(f.terminal()[0].data.state,'CANCELLED')
})

for(const mode of ['entityGone','playerLeft','invalid','replacement','missing','dimension','respawn','death','distance','badPosition']) {
  test(`C/D: follow ${mode} ends promptly and never reacquires`,async t=>{
    const f=fixture(t),target=f.target();f.start('follow_player',{session_id:'session',player:'Near'});await turn()
    if(mode==='entityGone')f.bot.emit('entityGone',target)
    if(mode==='playerLeft')f.bot.emit('playerLeft',{username:'Near'})
    if(mode==='invalid')target.isValid=false
    if(mode==='replacement')f.bot.entities[2]={...target}
    if(mode==='missing')delete f.bot.entities[2]
    if(mode==='dimension'){f.bot.game.dimension='the_nether';f.bot.emit('game')}
    if(mode==='respawn'||mode==='death')f.bot.emit(mode)
    if(mode==='distance')target.position.x=100
    if(mode==='badPosition')target.position.x=NaN
    f.nav.poll();assert.equal(f.terminal().length,1);assert.equal(f.nav.status().active_task,null)
    f.bot.emit('entitySpawn',target);assert.equal(f.calls.filter(c=>c[0]==='follow').length,1)
  })
}

test('D: cancellation before launch, stale callback after new task and stale scoped stop are isolated',async t=>{
  const f=fixture(t),first=f.start();f.nav.stop(first.task_id,true);await turn()
  assert.ok(!f.calls.some(c=>c[0]==='move'));assert.equal(f.terminal()[0].data.error.message,'Emergency stop requested')
  f.start();await turn();const old=f.notices[0];f.nav.stop();const current=f.start();await turn()
  old({kind:'path',status:'noPath'});assert.equal(f.nav.status().active_task.task_id,current.task_id)
  assert.throws(()=>f.nav.stop(first.task_id),code('CONFLICT'));assert.equal(f.nav.status().active_task.task_id,current.task_id)
})

test('D: independent timeout, stationary stuck, replan storm and fixed-target oscillation are bounded',async t=>{
  const f=fixture(t);f.start('move_to',{...f.params,timeout_ms:100});await turn();f.advance(101)
  assert.equal(f.terminal().at(-1).data.error.code,'NAVIGATION_TIMEOUT')
  f.start();await turn();f.advance(8001);assert.equal(f.terminal().at(-1).data.error.code,'STUCK')
  f.start();await turn();for(let i=0;i<21;i++)f.notices.at(-1)({kind:'reset',reason:'block_updated'})
  assert.equal(f.terminal().at(-1).data.error.code,'REPLAN_LIMIT')
  const detector=new StuckDetector({x:0,y:0,z:0},0)
  let stuck=false;for(let i=1;i<=22;i++)stuck=detector.sample({x:i%2,y:0,z:0},{x:10,y:0,z:0},false,i*1000)
  assert.equal(stuck,true)
})

test('D: wall-clock timer works even without physics ticks',async t=>{
  const f=fixture(t);f.start('look_at',{...f.params,timeout_ms:100});await turn()
  // Use a real clock instance for this liveness property.
  const events=[], nav=new NavigationController(f.bot,'s','Companion',(e,d)=>events.push({e,d}),()=>true,()=>f.driver)
  t.after(()=>nav.close());nav.start('look_at',{...f.params,session_id:'s',timeout_ms:100},'clock')
  await new Promise(resolve=>setTimeout(resolve,230))
  assert.equal(events.find(x=>x.e==='navigation_finished').d.error.code,'NAVIGATION_TIMEOUT')
})

test('D/E: ConnectionManager disconnect cleans task/listeners and old session cannot finish a new task',async t=>{
  const bots=[],notices=[],events=[]
  const m=new ConnectionManager(()=>{const b=new FakeBot();bots.push(b);return b},(event,data)=>events.push({event,data}),undefined,undefined,
    ()=>({move:(...args)=>notices.push(args.at(-1)),follow:()=>{},look:async()=>{},stop:()=>{},close:()=>{}}))
  t.after(()=>m.shutdown());let p=m.connect(1234,'Companion');bots[0].ready();await p
  const old=m.sessionId;m.navigate('move_to',{session_id:old,x:8,y:64,z:2},'first');await turn()
  await m.disconnect();assert.equal(events.filter(e=>e.event==='navigation_finished').length,1)
  assert.deepEqual(bots[0].eventNames(),['error']);assert.equal(m.navigationStatus().active_task,null)
  p=m.connect(1234,'Companion');bots[1].ready();await p
  const current=m.navigate('move_to',{session_id:m.sessionId,x:8,y:64,z:2},'next');await turn()
  notices[0]({kind:'reached'});bots[0].emit('end');assert.equal(m.navigationStatus().active_task.task_id,current.task_id)
  assert.throws(()=>m.stopMovement({session_id:old}),code('CONFLICT'))
})

test('E: IPC acceptance precedes lifecycle events, terminal bypasses event flood, emergency bypasses rate limit',async t=>{
  const input=new PassThrough(),signals=new EventEmitter(),frames=[],bot=new FakeBot()
  const output=new Writable({write(c,_e,done){frames.push(JSON.parse(c.toString()));done()}})
  const server=new IpcServer(input,output,()=>bot,signals,undefined,()=>({move:()=>{},follow:()=>{},look:async()=>{},stop:()=>{},close:()=>{}}))
  t.after(()=>server.close());const send=(id,method,params={})=>input.write(JSON.stringify(request(id,method,params))+'\n')
  send('c','connect',{port:1234,test_world:true,permission:'Companion'});bot.ready();await turn()
  const session=server.manager.sessionId
  send('nav','move_to',{session_id:session,x:8,y:64,z:2});await turn()
  assert.ok(frames.findIndex(f=>f.request_id==='nav')<frames.findIndex(f=>f.event==='navigation_started'))
  for(let i=0;i<150;i++){bot.emit('chat','Near','flood');send(`f${i}`,'get_status')}
  send('stop','stop_movement',{emergency:true});await turn()
  assert.equal(frames.find(f=>f.request_id==='stop').ok,true)
  assert.equal(frames.filter(f=>f.event==='navigation_finished').length,1)
  assert.ok(frames.some(f=>f.error?.code==='RATE_LIMITED'))
  await server.close();assert.equal(await server.done,0)
})

test('D: driver stop/close exceptions fail closed, never claim a successful stop, and release listeners',async t=>{
  const f=fixture(t);f.start();await turn()
  f.driver.stop=()=>{throw new Error('broken driver')};f.driver.close=()=>{throw new Error('broken close')}
  assert.throws(()=>f.nav.stop(),code('NAVIGATION_FAILED'))
  assert.equal(f.terminal().length,1);assert.equal(f.terminal()[0].data.state,'FAILED')
  assert.ok(f.bot.destroyed>0);assert.throws(()=>f.start(),code('NOT_READY'))
  f.nav.close();assert.equal(f.bot.listenerCount('physicsTick'),0)
})

test('A: partial driver initialization is a rejected task and cannot be retried on the same session',t=>{
  const bot=new FakeBot();bot.ready();let calls=0
  const nav=new NavigationController(bot,'s','Companion',()=>assert.fail('rejected task emits nothing'),()=>true,()=>{calls++;throw new Error('partial injection')})
  t.after(()=>nav.close())
  const params={session_id:'s',x:8,y:64,z:2}
  assert.throws(()=>nav.start('move_to',params,'first'),code('NAVIGATION_UNAVAILABLE'))
  assert.throws(()=>nav.start('move_to',params,'second'),code('NOT_READY'))
  assert.equal(calls,1);assert.equal(nav.status().active_task,null)
})

test('D: normal disconnect cleanup keeps emergency stop idempotent',async t=>{
  const f=fixture(t);f.start();await turn();f.nav.close('CANCELLED','Disconnect')
  assert.equal(f.nav.stop(undefined,true).stopped,true)
  assert.equal(f.terminal().length,1)
})
