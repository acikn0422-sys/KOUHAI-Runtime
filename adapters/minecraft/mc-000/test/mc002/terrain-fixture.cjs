'use strict'
const { Vec3 } = require('vec3')
const { Physics, PlayerState } = require('prismarine-physics')
const { FakeBot } = require('../mc001/fixtures.cjs')
const registry = require('prismarine-registry')('26.1')
const Block = require('prismarine-block')(registry)
function terrainBot(layout = () => undefined) {
  const bot = new FakeBot(); bot.ready()
  bot.registry = registry
  bot.entity = {...bot.entity, position:new Vec3(0.5,64,0.5),velocity:new Vec3(0,0,0),onGround:true,
    yaw:0,pitch:0,eyeHeight:1.62,height:1.8,width:0.6,effects:{},attributes:{}}
  bot.entities = {1:bot.entity}
  bot.inventory = {items:()=>[],slots:[]}
  bot.controlState = {forward:false,back:false,left:false,right:false,jump:false,sprint:false,sneak:false}
  bot.controls=[];bot.mutations=[];bot.looks=[]
  bot.setControlState = (key,value)=>{bot.controlState[key]=value;bot.controls.push([key,value])}
  bot.clearControlStates = ()=>{for(const key of Object.keys(bot.controlState))bot.setControlState(key,false)}
  bot.look=async (yaw,pitch)=>{bot.looks.push([yaw,pitch]);bot.entity.yaw=yaw;bot.entity.pitch=pitch}
  bot.lookAt=async(point,force)=>{const d=point.minus(bot.entity.position.offset(0,bot.entity.eyeHeight,0));await bot.look(Math.atan2(-d.x,-d.z),Math.atan2(d.y,Math.hypot(d.x,d.z)),force)}
  for(const name of ['dig','placeBlock','_placeBlockWithOptions','activateBlock','attack','activateItem','equip','toss','clickWindow'])bot[name]=()=>{bot.mutations.push(name);return Promise.resolve()}
  bot.blockAt = p=>{
    const q=p.floored()
    if(Math.abs(q.x)>40||Math.abs(q.z)>40||q.y<60||q.y>85)return null
    const name=layout(q)??(q.y<=63?'stone':'air')
    const block=Block.fromStateId(registry.blocksByName[name].defaultState,0);block.position=q;return block
  }
  const world={getBlock:p=>bot.blockAt(p)}
  bot.physics=Physics(registry,world)
  bot.step=()=>{bot.physics.simulatePlayer(new PlayerState(bot,bot.controlState),world).apply(bot);bot.emit('physicsTick')}
  return bot
}
module.exports={terrainBot,registry}
