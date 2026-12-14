'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Vec3 } = require('vec3')
const { terrainBot } = require('../mc002/terrain-fixture.cjs')
const { WorldScanner, trace } = require('../../dist/world-scanner.js')
const { worldConfig } = require('../../dist/world-config.js')
const { validateWorld } = require('../../dist/world-params.js')
const code = c => e => e.code === c
const fixture = (layout, config={}) => { const bot=terrainBot(layout);return {bot,scanner:new WorldScanner(bot,'s',worldConfig(config),()=>true)} }

test('A: exact negative coordinates, air distinct from unloaded; detached JSON result',()=>{
  const {scanner}=fixture(p=>p.x===-2&&p.y===64?'oak_planks':undefined)
  const r=scanner.get({x:-2,y:64,z:0});assert.equal(r.name,'oak_planks');assert.deepEqual(r.position,{x:-2,y:64,z:0})
  assert.equal(r.availability,'PRESENT');assert.deepEqual(JSON.parse(JSON.stringify(r)),r)
  assert.equal(scanner.get({x:1,y:64,z:0}).availability,'AIR')
  assert.throws(()=>scanner.get({x:50,y:64,z:0}),code('CHUNK_NOT_LOADED'))
  for(const x of [1.5,NaN,Infinity,30000000,'1'])assert.throws(()=>scanner.get({x,y:64,z:0}),code('INVALID_PARAMS'))
})
test('A: bounded deterministic search yields to event loop; counts and unknown coverage',async()=>{
  const {scanner}=fixture();let ticks=0;const timer=setInterval(()=>ticks++,0)
  try {
    const r=await scanner.find({name:'stone',radius:16,count:3});assert.equal(r.results.length,3);assert.ok(r.truncated);assert.ok(ticks>0)
    assert.ok(r.unknown_cells>0);assert.equal(r.coverage,'PARTIAL_UNKNOWN')
    assert.deepEqual(r.results.map(r=>r.position),[{x:0,y:63,z:0},{x:-1,y:63,z:0},{x:0,y:63,z:-1}])
    assert.ok(r.results.every(r=>r.distance<=16));assert.doesNotThrow(()=>JSON.stringify(r))
  } finally {clearInterval(timer)}
})
test('A: concurrency, repeat frequency, config and per-call expansion are rejected',async()=>{
  const {scanner}=fixture();const p=scanner.find({name:'stone'})
  await assert.rejects(scanner.find({name:'stone'}),code('BUSY'));await p
  await assert.rejects(scanner.find({name:'stone'}),code('RATE_LIMITED'))
  for(const bad of [{radius:17},{count:33},{name:'fake_block'}])await assert.rejects(scanner.find({name:'stone',...bad}),code('INVALID_PARAMS'))
  for(const bad of [{maxRadius:33},{batchCells:99999},{scanIntervalMs:0},{maxCells:1e9},{reach:5}])assert.throws(()=>worldConfig(bad),code('INVALID_PARAMS'))
  await assert.rejects(fixture(undefined,{maxCells:10}).scanner.find({name:'stone'}),code('INVALID_PARAMS'))
  assert.throws(()=>validateWorld('find_blocks',{name:'stone',maxCells:1e9}),code('INVALID_PARAMS'))
})
test('A: world invalidation cancels a yielded scan',async()=>{
  const {scanner}=fixture();const p=scanner.find({name:'stone'});scanner.invalidate()
  await assert.rejects(p,code('WORLD_CHANGED'))
})
test('A: cursor handles zero yaw/pitch and distinguishes hit, clear and unknown',()=>{
  const {bot,scanner}=fixture(p=>p.x===0&&p.y===65&&p.z===-3?'stone':undefined)
  bot.entity.yaw=0;bot.entity.pitch=0
  const r=scanner.look({max_distance:8});assert.equal(r.target.name,'stone');assert.deepEqual(r.target.position,{x:0,y:65,z:-3})
  assert.equal(r.target.visibility,'VISIBLE')
  bot.entity.yaw=Math.PI;assert.equal(scanner.look({max_distance:8}).availability,'NO_TARGET_LOADED')
  bot.entity.position=new Vec3(0.5,84,0.5);bot.entity.pitch=Math.PI/2
  assert.equal(scanner.look({max_distance:8}).availability,'UNKNOWN')
})
test('A: occlusion is measured and unknown cells cannot be seen through',()=>{
  const {bot,scanner}=fixture(p=>p.x===0&&p.y===65&&[-2,-4].includes(p.z)?'stone':undefined)
  assert.equal(scanner.get({x:0,y:65,z:-4}).visibility,'OCCLUDED')
  assert.equal(scanner.get({x:0,y:65,z:-2}).visibility,'VISIBLE')
  const old=bot.blockAt;bot.blockAt=p=>p.z===-1?null:old(p)
  assert.equal(scanner.get({x:0,y:65,z:-4}).visibility,'UNKNOWN')
  assert.equal(trace(bot,scanner.eye(),{x:0,y:0,z:-1},8).kind,'UNKNOWN')
})
test('A: dimension height is checked before block reads, including cursor and search edges',async()=>{
 const {bot,scanner}=fixture();bot.game.minY=64;bot.game.height=16
 assert.throws(()=>scanner.get({x:0,y:63,z:0}),code('INVALID_PARAMS'))
 const r=await scanner.find({name:'stone',radius:2});assert.equal(r.results.length,0);assert.ok(r.outside_world_cells>0)
})
test('A: concurrent movement does not change scan-origin distances or deterministic ordering',async()=>{
 const {bot,scanner}=fixture(undefined,{batchCells:1});const pending=scanner.find({name:'stone',radius:2,count:3})
 bot.entity.position=new Vec3(20.5,64,0.5);const r=await pending
 assert.deepEqual(r.origin,{x:0.5,y:64,z:0.5});assert.equal(r.results[0].distance,0.5)
 for(let i=1;i<r.results.length;i++)assert.ok(r.results[i-1].distance<=r.results[i].distance)
})
