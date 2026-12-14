'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict')
const {WorldScanner}=require('../../dist/world-scanner.js'),{worldConfig}=require('../../dist/world-config.js')
const {ObjectRegistry}=require('../../dist/object-registry.js'),{PermissionGuard}=require('../../dist/permission-guard.js')
const {InteractionPolicy}=require('../../dist/interaction-policy.js'),{ContainerSession}=require('../../dist/container-session.js')
const {InteractionController}=require('../../dist/interaction.js'),{TaskArbiter}=require('../../dist/task-arbiter.js')
const {NavigationController}=require('../../dist/navigation.js')
const {actionBot}=require('./actions-fixture.cjs'),{turn}=require('../mc001/fixtures.cjs')
const code=c=>e=>e.code===c
function fixture(t,name='lever',grants=['world.interact','container.inspect']) {
 const f=actionBot(name),events=[],arbiter=new TaskArbiter(),cfg=worldConfig({timeoutMs:100,regions:[{dimension:'overworld',min:{x:-5,y:60,z:-5},max:{x:10,y:70,z:10}}]})
 const scanner=new WorldScanner(f.bot,'s',cfg,()=>true),registry=new ObjectRegistry(scanner),guard=new PermissionGuard(grants,cfg,()=>true)
 const containers=new ContainerSession(f.bot,f.boundary),policy=new InteractionPolicy(registry,guard)
 let now=0;const actions=new InteractionController(registry,policy,containers,f.boundary,arbiter,(e,d)=>events.push({e,d}),()=>now)
 t.after(()=>{actions.close();containers.close();registry.close();f.boundary.retire()})
 const ref=()=>registry.block(f.block()).object_id
 return {...f,events,arbiter,registry,guard,actions,ref,advance:()=>now+=1000,start:(method='interact_block')=>actions.start(method,{session_id:'s',object_id:ref()},'req'),terminal:()=>events.filter(v=>v.e==='interaction_finished')}
}
function toggle(f){const b=f.block(),props=b.getProperties();for(let i=f.data.blocksByName[b.name].minStateId;i<=f.data.blocksByName[b.name].maxStateId;i++){
 const Block=require('prismarine-block')(f.data),next=Block.fromStateId(i,0),p=next.getProperties();if(p.powered===!props.powered&&Object.keys(props).every(k=>k==='powered'||p[k]===props[k])){f.bot.setBlock(i);return}}
 throw Error('No matching powered state')}
for(const name of ['lever','stone_button','oak_button'])test(`D: ${name} completes only with server-observable powered transition`,async t=>{
 const f=fixture(t,name),a=f.start();assert.equal(a.completed,false);assert.equal(f.actions.status().active_task.state,'PENDING');assert.notEqual(a.task_id,'req')
 await turn();await turn();assert.equal(f.bot.packets.length,1);assert.equal(f.terminal().length,0);assert.equal(f.actions.status().active_task.state,'VERIFYING')
 toggle(f);assert.equal(f.terminal()[0].d.state,'COMPLETED');assert.equal(f.terminal()[0].d.verification,'VERIFIED');assert.equal(f.terminal()[0].d.result.source,'SERVER_BLOCK_UPDATE')
 toggle(f);f.actions.stop();assert.equal(f.terminal().length,1)
})
test('D: API fulfillment without server update is UNVERIFIED and cannot blindly retry',async t=>{
 const f=fixture(t);f.start();await new Promise(r=>setTimeout(r,150));const result=f.terminal()[0].d
 assert.equal(result.state,'FAILED');assert.equal(result.error.code,'STATE_UNVERIFIED');assert.equal(result.verification,'UNVERIFIED')
 f.advance();assert.throws(()=>f.start(),code('OBJECT_STALE'));assert.equal(f.bot.activations,1)
})
test('D: permission, whitelist, region and reach checks reject before actions',t=>{
 const denied=fixture(t,'lever',[]);assert.throws(()=>denied.start(),code('PERMISSION_DENIED'));assert.equal(denied.bot.activations,0)
 const unsupported=fixture(t,'stone');assert.throws(()=>unsupported.start(),code('UNSUPPORTED_BLOCK'))
 const far=fixture(t);far.bot.entity.position.x=20;assert.throws(()=>far.start(),code('OUT_OF_RANGE'))
 const other=fixture(t);other.bot.game.dimension='the_nether';assert.throws(()=>other.start(),code('PERMISSION_DENIED'))
})
for(const when of ['queued','looking','beforePacket'])test(`D: cancellation at ${when} prevents delayed activation and emits one terminal`,async t=>{
 const f=fixture(t);let resume
 if(when==='looking')f.bot.beforeLook=()=>new Promise(r=>resume=r)
 if(when==='beforePacket')f.bot.beforePacket=()=>new Promise(r=>resume=r)
 const a=f.start();if(when!=='queued')await turn();f.actions.stop(a.task_id);if(resume)resume();await turn()
 assert.equal(f.terminal().length,1);assert.equal(f.terminal()[0].d.state,'CANCELLED')
 assert.equal(f.bot.packets.length,0)
 toggle(f);await turn();assert.equal(f.terminal().length,1)
})
test('D: changed target or revoked permission during Mineflayer await is rejected at packet boundary',async t=>{
 for(const mutation of ['target','permission']){
 const f=fixture(t);let resume;f.bot.beforePacket=()=>new Promise(r=>resume=r);f.start();await turn()
 if(mutation==='target')f.bot.setBlock('stone');else f.guard.revoke();resume();await turn()
 assert.equal(f.bot.packets.length,0);assert.equal(f.terminal()[0].d.error.code,mutation==='target'?'OBJECT_STALE':'PERMISSION_DENIED')
 }
})
test('D: shared arbitration rejects navigation/container competition in both directions',async t=>{
 const f=fixture(t),nav=new NavigationController(f.bot,'s','Companion',()=>{},()=>true,()=>({move(){},follow(){},look:async()=>{},stop(){},close(){}}),undefined,f.arbiter)
 t.after(()=>nav.close());f.start();assert.throws(()=>nav.start('move_to',{session_id:'s',x:5,y:64,z:0},'nav'),code('BUSY'));assert.throws(()=>f.start('inspect_container'),code('BUSY'))
 f.actions.stop();nav.start('move_to',{session_id:'s',x:5,y:64,z:0},'nav');f.advance();assert.throws(()=>f.start(),code('BUSY'));nav.stop()
})
test('D: world invalidation during verification stops once and old block callbacks cannot finish another task',async t=>{
 const f=fixture(t);f.start();await turn();f.actions.invalidate();toggle(f);await turn();assert.equal(f.terminal().length,1);assert.equal(f.terminal()[0].d.error.code,'WORLD_CHANGED')
 assert.equal(f.bot.listenerCount('blockUpdate'),1)
})
test('D: container tasks expose acceptance separately from closed, verified result',async t=>{
 const f=fixture(t,'chest'),a=f.start('inspect_container');assert.equal(a.accepted,true);await turn();await turn();f.bot.openTestWindow();await turn()
 assert.equal(f.terminal()[0].d.state,'COMPLETED');assert.equal(f.terminal()[0].d.result.slots[4].count,12);assert.equal(f.terminal()[0].d.result.closed,true)
})
test('D: offhand, sneaking, already-powered button and occlusion fail before activation',t=>{
 const hand=fixture(t);hand.bot.inventory.slots[45]={name:'stone',type:1,count:1};assert.throws(()=>hand.start(),code('SAFETY_VIOLATION'))
 const sneak=fixture(t);sneak.bot.controlState.sneak=true;assert.throws(()=>sneak.start(),code('SAFETY_VIOLATION'))
 const button=fixture(t,'stone_button');toggle(button);assert.throws(()=>button.start(),code('CONFLICT'))
 const blocked=fixture(t),old=blocked.bot.blockAt;blocked.bot.blockAt=p=>{if(p.x===1&&p.y===65){const b=old(new (require('vec3').Vec3)(0,63,0));b.position=p.clone();return b}return old(p)}
 assert.throws(()=>blocked.start(),code('OUT_OF_RANGE'))
})
test('D: actor can inspect a successfully closed chest again without reusing a failed attempt',async t=>{
 const f=fixture(t,'chest');const ref=f.ref()
 for(let i=0;i<2;i++){const a=f.actions.start('inspect_container',{session_id:'s',object_id:ref},`r${i}`);await turn();f.bot.openTestWindow();await turn();assert.equal(f.terminal().at(-1).d.task_id,a.task_id);assert.equal(f.terminal().at(-1).d.state,'COMPLETED');f.advance()}
 assert.equal(f.bot.closes,2);assert.equal(f.terminal().length,2)
})
test('D: powered update on a replaced lever orientation is not accepted as successful activation',async t=>{
 const f=fixture(t);f.start();await turn();const before=f.block().getProperties(),Block=require('prismarine-block')(f.data)
 for(let state=f.data.blocksByName.lever.minStateId;state<=f.data.blocksByName.lever.maxStateId;state++){
 const next=Block.fromStateId(state,0).getProperties();if(next.powered===true&&next.facing!==before.facing){f.bot.setBlock(state);break}}
 assert.equal(f.terminal().length,1);assert.equal(f.terminal()[0].d.error.code,'OBJECT_STALE');assert.equal(f.terminal()[0].d.verification,'UNVERIFIED')
})
