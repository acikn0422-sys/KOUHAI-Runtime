'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict')
const {ContainerSession}=require('../../dist/container-session.js')
const {InventoryInspector}=require('../../dist/inventory-inspector.js')
const {PermissionGuard,validateCapabilities}=require('../../dist/permission-guard.js')
const {worldConfig}=require('../../dist/world-config.js')
const {actionBot}=require('./actions-fixture.cjs')
const {turn}=require('../mc001/fixtures.cjs')
const code=c=>e=>e.code===c
function fixture(t){const f=actionBot(),session=new ContainerSession(f.bot,f.boundary);t.after(()=>session.close());return {...f,session}}
test('C: own inventory detached slot/count projection excludes cyclic metadata',()=>{
 const {bot}=actionBot();const item={name:'stone',count:3,type:1};item.nbt=item;bot.inventory.slots[9]=item
 const r=new InventoryInspector(bot,()=>true).get();assert.equal(r.slots[9].slot,9);assert.equal(r.slots[9].count,3);assert.doesNotThrow(()=>JSON.stringify(r))
 assert.equal(r.slots[0],null);assert.equal(bot.inventory.slots[9],item)
})
test('C: capabilities are independently explicit, fixed, host-allowed and region-fenced',()=>{
 assert.deepEqual(validateCapabilities('Companion',[],worldConfig()),[])
 for(const permission of ['Observer','Companion'])assert.throws(()=>validateCapabilities(permission,['container.inspect'],worldConfig()),code('PERMISSION_DENIED'))
 const cfg=worldConfig({capabilities:['container.inspect'],regions:[{dimension:'overworld',min:{x:0,y:64,z:0},max:{x:4,y:68,z:4}}]})
 const grants=validateCapabilities('Companion',['container.inspect'],cfg),guard=new PermissionGuard(grants,cfg,()=>true)
 guard.check('container.inspect','overworld',{x:2,y:65,z:0})
 assert.throws(()=>guard.check('world.interact','overworld',{x:2,y:65,z:0}),code('PERMISSION_DENIED'))
 assert.throws(()=>guard.check('container.inspect','the_nether',{x:2,y:65,z:0}),code('PERMISSION_DENIED'))
 guard.revoke();assert.throws(()=>guard.check('container.inspect','overworld',{x:2,y:65,z:0}),code('PERMISSION_DENIED'))
})
test('C: chest snapshot preserves items and closes window; second open cannot overlap',async t=>{
 const f=fixture(t),signal=new AbortController();const pending=f.session.read(f.block(),1000,signal.signal,()=>{},()=>{})
 await assert.rejects(f.session.read(f.block(),1000,signal.signal,()=>{},()=>{}),code('BUSY'))
 await turn();const w=f.bot.openTestWindow(),before=JSON.stringify(w.slots),result=await pending
 assert.equal(result.slots[4].count,12);assert.equal(result.slots[4].slot,4);assert.equal(result.slot_count,27)
 assert.equal(JSON.stringify(w.slots),before);assert.equal(f.bot.currentWindow,null);assert.equal(f.bot.closes,1)
 assert.deepEqual(f.bot.packets.map(p=>p.name),['block_place','close_window'])
})
for(const mode of ['timeout','cancel','disconnect'])test(`C: ${mode} cleans pending inspection and closes late window`,async t=>{
 const f=fixture(t),signal=new AbortController(),before=f.bot.listenerCount('windowOpen')
 const p=f.session.read(f.block(),20,signal.signal,()=>{},()=>{});await turn()
 if(mode==='cancel')signal.abort();if(mode==='disconnect')f.session.close()
 await assert.rejects(p,code(mode==='timeout'?'INTERACTION_TIMEOUT':mode==='cancel'?'CANCELLED':'CONNECTION_LOST'))
 if(mode!=='disconnect'){f.bot.openTestWindow();await turn();assert.equal(f.bot.currentWindow,null);assert.equal(f.bot.listenerCount('windowOpen'),before);assert.throws(()=>f.session.available(),code('NOT_READY'))}
 else assert.equal(f.bot.listenerCount('windowOpen'),0)
})
test('C: abort between Mineflayer await and packet cannot send; prohibited operations and transfers are fenced',async t=>{
 const f=fixture(t),signal=new AbortController();let resume;f.bot.beforePacket=()=>new Promise(r=>resume=r)
 const p=f.session.read(f.block(),500,signal.signal,()=>{},()=>{});signal.abort();await assert.rejects(p,code('CANCELLED'));resume();await turn()
 assert.equal(f.bot.packets.length,0)
 for(const method of ['dig','placeBlock','attack','activateItem','openContainer','activateBlock','clickWindow','transfer'])assert.throws(()=>f.bot[method](),code('PERMISSION_DENIED'))
 for(const packet of ['block_dig','use_item','use_entity','window_click','block_place'])assert.throws(()=>f.bot._client.write(packet,{}),code('PERMISSION_DENIED'))
})
test('C: non-chest and nonempty hand rejected before packets; malformed window fails and closes',async t=>{
 const f=fixture(t);f.bot.setBlock('barrel');await assert.rejects(f.session.read(f.block(),100,new AbortController().signal,()=>{},()=>{}),code('UNSUPPORTED_BLOCK'))
 f.bot.setBlock('chest');f.bot.heldItem={name:'stone',count:1,type:1}
 await assert.rejects(f.session.read(f.block(),100,new AbortController().signal,()=>{},()=>{}),code('SAFETY_VIOLATION'));assert.equal(f.bot.packets.length,0)
 f.bot.heldItem=null;const p=f.session.read(f.block(),100,new AbortController().signal,()=>{},()=>{});await turn()
 const w={id:1,type:'minecraft:furnace',inventoryStart:3,inventoryEnd:39,slots:Array(39).fill(null)};f.bot.currentWindow=w;f.bot.emit('windowOpen',w)
 await assert.rejects(p,code('UNSUPPORTED_BLOCK'));assert.equal(f.bot.currentWindow,null)
})
test('C: unreceived inventory is unknown, not empty; server sync, respawn reset and listener cleanup',()=>{
 const {InventoryKnowledge}=require('../../dist/inventory-knowledge.js'),{EventEmitter}=require('node:events')
 const {bot}=actionBot();bot._client=new EventEmitter();const knowledge=new InventoryKnowledge(bot)
 const inventory=new InventoryInspector(bot,()=>knowledge.ready())
 assert.throws(()=>inventory.get(),code('NOT_READY'))
 bot._client.emit('window_items',{windowId:3,items:Array(46).fill(null)});assert.equal(knowledge.ready(),false)
 bot._client.emit('window_items',{windowId:0,items:Array(46).fill(null)});assert.equal(inventory.get().slot_count,46)
 bot.emit('respawn');assert.equal(knowledge.ready(),false);knowledge.close();assert.equal(bot._client.listenerCount('window_items'),0)
})
test('C: double chest layout is supported, close failures fail closed and retire the transport',async t=>{
 const f=fixture(t);const p=f.session.read(f.block(),500,new AbortController().signal,()=>{},()=>{});await turn()
 const w={id:7,type:'minecraft:generic_9x6',inventoryStart:54,inventoryEnd:90,slots:Array(90).fill(null)}
 w.slots[53]={name:'oak_planks',type:2,count:64};f.bot.currentWindow=w;f.bot.emit('windowOpen',w)
 assert.equal((await p).slots[53].count,64);assert.equal(f.bot.currentWindow,null)
 const fail=f.session.read(f.block(),500,new AbortController().signal,()=>{},()=>{});await turn()
 f.bot.closeWindow=async()=>{throw Error('close rejected')};f.bot.openTestWindow()
 await assert.rejects(fail,code('STATE_UNVERIFIED'));assert.ok(f.bot.destroyed>0);assert.throws(()=>f.session.available(),code('NOT_READY'))
})
