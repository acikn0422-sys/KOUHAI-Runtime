'use strict'
const { terrainBot, registry: data } = require('../mc002/terrain-fixture.cjs')
const { Vec3 } = require('vec3')
const { EventEmitter } = require('node:events')
const Block = require('prismarine-block')(data)
const {operationBoundary}=require('../../dist/operation-boundary.js')
function actionBot(name='chest') {
 let state=data.blocksByName[name].defaultState
 const bot=terrainBot();bot.inventory.slots=Array(46).fill(null);bot.packets=[];bot.closes=0;bot.activations=0
 const originalLook=bot.look;bot.look=async (...args)=>{await bot.beforeLook?.();return originalLook(...args)}
 bot._client=Object.assign(new EventEmitter(),bot._client)
 const old=bot.blockAt
 bot.blockAt=p=>{if(p.floored().equals(new Vec3(2,65,0))){const b=Block.fromStateId(state,0);b.position=new Vec3(2,65,0);return b}return old(p)}
 bot.setBlock=(nameOrState,emit=true)=>{const prev=bot.blockAt(new Vec3(2,65,0));state=typeof nameOrState==='number'?nameOrState:data.blocksByName[nameOrState].defaultState;const next=bot.blockAt(prev.position);if(emit)bot.emit('blockUpdate',prev,next)}
 bot._client.write=(name,data)=>{bot.packets.push({name,data});bot.onWrite?.(name,data)}
 bot.activateBlock=async b=>{bot.activations++;await bot.beforePacket?.();bot._client.write('block_place',{location:b.position,hand:0})}
 bot.supportFeature=name=>name==='stateIdUsed'
 bot.closeWindow=async w=>{bot.closes++;bot._client.write('close_window',{windowId:w.id});bot.currentWindow=null;bot.emit('windowClose',w)}
 bot.openTestWindow=()=>{const w={id:1,type:'minecraft:generic_9x3',inventoryStart:27,inventoryEnd:63,slots:Array(63).fill(null)}
 w.slots[4]={name:'stone',count:12,type:1,metadata:0,stackSize:64};bot.currentWindow=w;bot.emit('windowOpen',w);return w}
 return {bot,boundary:operationBoundary(bot),block:()=>bot.blockAt(new Vec3(2,65,0)),data}
}
module.exports={actionBot}
