'use strict'
const { once } = require('node:events')
const { Vec3 } = require('vec3')
const mc = require('minecraft-protocol')
const data = require('minecraft-data')('26.1')
const Chunk = require('prismarine-chunk')('26.1')
const near = '11111111-1111-4111-8111-111111111111'
async function protocolWorld(t) {
  const server=mc.createServer({host:'127.0.0.1',port:0,version:'26.1','online-mode':false,hideErrors:true})
  const clients=[],errors=[],packets=[],positions=[]
  server.on('error',e=>errors.push(e.message));server.on('connection',c=>c.on('error',e=>errors.push(e.message)))
  t.after(()=>{for(const c of clients)c.socket.destroy();server.close()})
  const column=new Chunk({minY:-64,worldHeight:384})
  for(let x=0;x<16;x++)for(let z=0;z<16;z++)column.setBlockStateId(new Vec3(x,63,z),data.blocksByName.stone.defaultState)
  const chunkData=column.dump()
  server.on('playerJoin',c=>{
    clients.push(c)
    c.on('packet',(p,m)=>{packets.push(m.name);if(['position','position_look'].includes(m.name))positions.push({x:p.x,y:p.y,z:p.z})})
    c.write('login',{...data.loginPacket,entityId:1})
    for(let x=-1;x<=1;x++)for(let z=-1;z<=1;z++)c.write('map_chunk',{x,z,heightmaps:[],chunkData,blockEntities:[],
      skyLightMask:[],blockLightMask:[],emptySkyLightMask:[],emptyBlockLightMask:[],skyLight:[],blockLight:[]})
    c.write('position',{teleportId:1,x:0.5,y:64,z:0.5,dx:0,dy:0,dz:0,yaw:0,pitch:0,flags:{}})
    c.write('update_health',{health:20,food:20,foodSaturation:5})
    c.write('player_info',{action:{add_player:true,update_game_mode:true,update_latency:true},data:[{uuid:near,player:{name:'FixtureNear',properties:[]},gamemode:1,latency:5}]})
    c.write('spawn_entity',{entityId:2,objectUUID:near,type:data.entitiesByName.player.id,x:14.5,y:64,z:0.5,
      velocity:{x:0,y:0,z:0},pitch:0,yaw:0,headPitch:0,objectData:0})
  })
  await once(server,'listening')
  return {server,clients,errors,packets,positions,port:server.socketServer.address().port,
    movePlayer:(x,z=0.5)=>clients.at(-1).write('sync_entity_position',{entityId:2,x,y:64,z,dx:0,dy:0,dz:0,yaw:0,pitch:0,onGround:true}),
    removePlayer:()=>clients.at(-1).write('entity_destroy',{entityIds:[2]})}
}
module.exports={protocolWorld}
