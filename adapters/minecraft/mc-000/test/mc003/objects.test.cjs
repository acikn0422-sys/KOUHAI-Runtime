'use strict'
const {test}=require('node:test'),assert=require('node:assert/strict')
const {terrainBot}=require('../mc002/terrain-fixture.cjs')
const {WorldScanner}=require('../../dist/world-scanner.js')
const {worldConfig}=require('../../dist/world-config.js')
const {ObjectRegistry}=require('../../dist/object-registry.js')
const {EntityObserver}=require('../../dist/entity-observer.js')
const code=c=>e=>e.code===c
function fixture(t,config={}) {let now=0,name='stone';const bot=terrainBot(p=>p.y===64&&p.x===2?name:undefined)
 const scanner=new WorldScanner(bot,'s',worldConfig(config),()=>true),registry=new ObjectRegistry(scanner,()=>now)
 t.after(()=>registry.close());return {bot,scanner,registry,ref:()=>registry.block(scanner.read({x:2,y:64,z:0})),advance:n=>now+=n,change:n=>name=n}}
test('B: stable session object IDs, detached JSON and TTL, bounded registry',t=>{
 const f=fixture(t,{maxObjects:1});const a=f.ref();assert.equal(a.object_id,f.ref().object_id);assert.equal(f.registry.resolve(a.object_id).name,'stone')
 assert.deepEqual(JSON.parse(JSON.stringify(a)),a);f.advance(30000);assert.throws(()=>f.registry.resolve(a.object_id),code('OBJECT_STALE'))
 const b=f.ref();assert.notEqual(b.object_id,a.object_id);f.registry.block(f.scanner.read({x:0,y:63,z:0}));assert.throws(()=>f.registry.resolve(b.object_id),code('OBJECT_STALE'))
 assert.throws(()=>f.registry.resolve('obj-other-session-reference'),code('OBJECT_STALE'));assert.throws(()=>f.registry.resolve('missing'),code('OBJECT_NOT_FOUND'))
})
test('B: revalidation rejects disappeared/replaced blocks and event-observed ABA replacement',t=>{
 const f=fixture(t);const a=f.ref();f.change('oak_planks');assert.throws(()=>f.registry.resolve(a.object_id),code('OBJECT_STALE'))
 const b=f.ref();f.change('air');assert.throws(()=>f.registry.resolve(b.object_id),code('OBJECT_NOT_FOUND'))
 f.change('stone');const c=f.ref(),old=f.scanner.read(c.position);f.change('oak_planks');f.bot.emit('blockUpdate',old,f.scanner.read(c.position));f.change('stone')
 assert.throws(()=>f.registry.resolve(c.object_id),code('OBJECT_STALE'))
})
for(const event of ['chunkColumnUnload','respawn','death','dimension','close'])test(`B: ${event} permanently invalidates references`,t=>{
 const f=fixture(t),a=f.ref();if(event==='dimension'){f.bot.game.dimension='the_nether';f.bot.emit('game');f.bot.game.dimension='overworld';f.bot.emit('game')}
 else if(event==='close')f.registry.close();else f.bot.emit(event)
 assert.throws(()=>f.registry.resolve(a.object_id),code('OBJECT_STALE'))
})
test('B: entities classify player, mob, item and other; replacement/Gone cannot reuse IDs',async t=>{
 const f=fixture(t),types=[['player','player','PLAYER'],['mob','cow','MOB'],['other','item','DROPPED_ITEM'],['other','boat','OTHER_ENTITY']]
 types.forEach(([type,name],i)=>f.bot.entities[i+2]={id:i+2,uuid:`u${i}`,type,name,position:{x:2+i,y:64,z:0},height:1})
 const result=await new EntityObserver(f.registry).get({});assert.deepEqual(result.results.map(e=>e.type),types.map(v=>v[2]))
 const a=result.results[0];f.bot.entities[2]={...f.bot.entities[2]};assert.throws(()=>f.registry.resolve(a.object_id),code('OBJECT_STALE'))
 const b=result.results[1];f.bot.emit('entityGone',f.bot.entities[3]);assert.throws(()=>f.registry.resolve(b.object_id),code('OBJECT_STALE'))
 const c=result.results[2];delete f.bot.entities[4];assert.throws(()=>f.registry.resolve(c.object_id),code('OBJECT_NOT_FOUND'))
})
