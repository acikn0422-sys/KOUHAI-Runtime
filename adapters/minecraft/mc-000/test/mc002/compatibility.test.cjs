'use strict'
const {test}=require('node:test')
const assert=require('node:assert/strict')
const {PathfinderDriver,safeMovements,FeetGoal}=require('../../dist/navigation-driver.js')
const {NavigationController}=require('../../dist/navigation.js')
const {terrainBot,registry}=require('./terrain-fixture.cjs')
const {turn}=require('../mc001/fixtures.cjs')
function plan(bot,target,radius=1){
  const driver=new PathfinderDriver(bot)
  const movements=safeMovements(bot,bot.entity.position,32)
  const generator=bot.pathfinder.getPathFromTo(movements,bot.entity.position,new FeetGoal(target,radius),{timeout:1500,tickTimeout:20})
  let result;for(const step of generator)result=step.result
  driver.close();return result
}
const safe=path=>path.every(n=>n.toBreak.length===0&&n.toPlace.length===0&&!n.parkour)

test('A: pinned pathfinder loads actual 26.1 registry, plans ten blocks and preserves safe movement flags',()=>{
  assert.equal(require('mineflayer/package.json').version,'4.39.0')
  assert.equal(require('mineflayer-pathfinder/package.json').version,'2.4.5')
  assert.equal(registry.version.minecraftVersion,'26.1')
  const bot=terrainBot(),m=safeMovements(bot,bot.entity.position,64)
  for(const key of ['canDig','canOpenDoors','allow1by1towers','allowParkour','allowSprinting','allowFreeMotion','infiniteLiquidDropdownDistance'])assert.equal(m[key],false)
  assert.equal(m.maxDropDown,1);assert.deepEqual(m.scafoldingBlocks,[]);assert.equal(m.openable.size,0)
  const result=plan(bot,{x:10.5,y:64,z:0.5})
  assert.equal(result.status,'success');assert.ok(result.path.length>0);assert.ok(safe(result.path))
})

test('A/B: actual planner routes around a two-high wall and traverses a one-block stair without edits',()=>{
  const wall=terrainBot(p=>p.x===4&&Math.abs(p.z)<=2&&p.y>=64&&p.y<=65?'stone':undefined)
  let result=plan(wall,{x:10.5,y:64,z:0.5});assert.equal(result.status,'success');assert.ok(safe(result.path))
  assert.ok(result.path.some(p=>Math.floor(p.z)<-2||Math.floor(p.z)>2))
  const stair=terrainBot(p=>p.x>=4&&p.y===64?'stone':undefined)
  result=plan(stair,{x:10.5,y:65,z:0.5});assert.equal(result.status,'success');assert.ok(safe(result.path));assert.ok(result.path.some(p=>p.y===65))
})

test('A/B: enclosed goal, chasm, tower and closed gate cannot be solved by modifying blocks',()=>{
  const layouts=[
    p=>(p.x===4||p.x===8||p.z===-2||p.z===2)&&p.x>=4&&p.x<=8&&p.z>=-2&&p.z<=2&&p.y>=64&&p.y<68?'stone':undefined,
    p=>p.x>=3&&p.x<=5&&p.y<=63?'air':undefined,
    p=>p.x===6&&p.z===0&&p.y>=64&&p.y<=67?'stone':undefined,
    p=>p.x===3&&p.y===64?'oak_fence_gate':p.x===3&&p.y===65?'stone':undefined
  ]
  for(let i=0;i<layouts.length;i++){
    const result=plan(terrainBot(layouts[i]),{x:6.5,y:i===2?68:64,z:0.5})
    assert.equal(result.status,'noPath',`layout ${i}`);assert.ok(safe(result.path))
  }
})

test('A/D: operation fence blocks original mutation methods even if movement flags are changed',()=>{
  const bot=terrainBot(),driver=new PathfinderDriver(bot),events=[]
  driver.move({x:10.5,y:64,z:0.5},1,bot.entity.position,64,e=>events.push(e))
  bot.pathfinder.movements.canDig=true;bot.pathfinder.movements.canOpenDoors=true
  for(const method of ['dig','placeBlock','_placeBlockWithOptions','activateBlock','attack','activateItem','equip','toss','clickWindow'])assert.throws(()=>bot[method](),e=>e.code==='PERMISSION_DENIED')
  assert.deepEqual(bot.mutations,[]);assert.ok(events.some(e=>e.code==='SAFETY_VIOLATION'))
  driver.close();bot.setControlState('forward',true);assert.equal(bot.controlState.forward,false)
  assert.throws(()=>bot.dig(),e=>e.code==='PERMISSION_DENIED')
})

test('A/D: cancellation inside real path_update cannot re-arm controls or retain computed path after the tick',()=>{
  const bot=terrainBot(),driver=new PathfinderDriver(bot)
  driver.move({x:10.5,y:64,z:0.5},1,bot.entity.position,64,()=>driver.stop())
  bot.emit('physicsTick');assert.equal(bot.pathfinder.goal,null);assert.equal(bot.pathfinder.isMoving(),false)
  assert.ok(Object.values(bot.controlState).every(v=>!v))
  for(let i=0;i<50;i++)bot.emit('physicsTick')
  assert.ok(!bot.controls.some(([_key,v])=>v));driver.close()
  assert.equal(bot.listenerCount('physicsTick'),0)
})

for(const [name,layout,target] of [
  ['flat',()=>undefined,{x:10.5,y:64,z:0.5}],
  ['obstacle',p=>p.x===4&&Math.abs(p.z)<=2&&p.y>=64&&p.y<=65?'stone':undefined,{x:10.5,y:64,z:0.5}],
  ['stair',p=>p.x>=4&&p.y===64?'stone':undefined,{x:10.5,y:65,z:0.5}]
])test(`A/B: real pathfinder + prismarine physics on in-memory 26.1 ${name} terrain`,async t=>{
  const bot=terrainBot(layout),events=[];let clock=0
  const nav=new NavigationController(bot,'s','Companion',(event,data)=>events.push({event,data}),()=>true,undefined,()=>clock)
  t.after(()=>nav.close());nav.start('move_to',{session_id:'s',...target},'synthetic');await turn()
  for(let i=0;i<600&&nav.status().active_task;i++){clock+=50;bot.step()}
  const terminal=events.find(e=>e.event==='navigation_finished')?.data
  assert.equal(terminal?.state,'SUCCEEDED',JSON.stringify(terminal))
  assert.ok(bot.entity.position.distanceTo(target)<=1)
  assert.deepEqual(bot.mutations,[]);assert.ok(!bot.controls.some(([key,v])=>key==='sprint'&&v))
})

test('A: custom coordinate goal is stable across upstream partial-path node post-processing',()=>{
  const g=new FeetGoal({x:-10.5,y:64,z:-0.5},1)
  assert.equal(g.isEnd({x:-11,y:64,z:-1}),true)
  assert.equal(g.isEnd({x:-10.5,y:64,z:-0.5}),true)
  assert.equal(g.heuristic({x:-11,y:64,z:-1}),g.heuristic({x:-10.5,y:64,z:-0.5}))
})

test('A: unsupported runtime fails explicitly without starting movement',()=>{
  const bot=terrainBot();bot.version='1.21.1'
  assert.throws(()=>new PathfinderDriver(bot),e=>e.code==='NAVIGATION_UNAVAILABLE')
  assert.ok(!bot.controls.some(([_k,v])=>v))
})

test('A: path excludes damaging support blocks and pressure plates',()=>{
  for(const hazard of ['magma_block','stone_pressure_plate']){
    const y=hazard==='magma_block'?63:64
    const bot=terrainBot(p=>p.x===4&&Math.abs(p.z)<=2&&p.y===y?hazard:undefined)
    const result=plan(bot,{x:10.5,y:64,z:0.5})
    assert.equal(result.status,'success');assert.ok(safe(result.path))
    assert.ok(!result.path.some(p=>Math.floor(p.x)===4&&Math.abs(Math.floor(p.z))<=2))
  }
})
