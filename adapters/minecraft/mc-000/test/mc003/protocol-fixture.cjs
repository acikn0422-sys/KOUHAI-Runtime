'use strict'
const {once}=require('node:events'),{Vec3}=require('vec3')
const mc=require('minecraft-protocol'),data=require('minecraft-data')('26.1')
const Chunk=require('prismarine-chunk')('26.1'),Block=require('prismarine-block')('26.1'),Item=require('prismarine-item')('26.1')
async function protocolWorld(t){
 const server=mc.createServer({host:'127.0.0.1',port:0,version:'26.1','online-mode':false,hideErrors:true})
 const clients=[],packets=[],errors=[],states=new Map(),positions=[]
 const key=p=>`${p.x},${p.y},${p.z}`,lever={x:2,y:65,z:0},button={x:1,y:65,z:3},chest={x:2,y:64,z:2}
 for(const [p,name] of [[lever,'lever'],[button,'stone_button'],[chest,'chest']])states.set(key(p),data.blocksByName[name].defaultState)
 const world={clients,packets,errors,positions,lever,button,chest,respond:true}
 server.on('error',e=>errors.push(e.message));server.on('connection',c=>c.on('error',e=>errors.push(e.message)))
 t.after(()=>{for(const c of clients)c.socket.destroy();server.close()})
 const update=(p,state)=>{states.set(key(p),state);for(const c of clients)c.write('block_change',{location:p,type:state})}
 const open=()=>{const c=clients.at(-1);c.write('open_window',{windowId:1,inventoryType:2,windowTitle:{type:'string',value:'Test chest'}})
 const items=Array.from({length:63},()=>Item.toNotch(null));items[4]=Item.toNotch(new Item(data.itemsByName.stone.id,12));items[27]=Item.toNotch(new Item(data.itemsByName.oak_planks.id,7))
 c.write('window_items',{windowId:1,stateId:1,items,carriedItem:Item.toNotch(null)})}
 server.on('playerJoin',c=>{
  clients.push(c);c.on('packet',(p,m)=>{packets.push({name:m.name,data:p});if(['position','position_look'].includes(m.name))positions.push(p)
   if(m.name==='block_place'&&world.respond){const b=Block.fromStateId(states.get(key(p.location)),0)
    if(b.name==='chest'){open();return}
    for(let i=data.blocksByName[b.name].minStateId;i<=data.blocksByName[b.name].maxStateId;i++){
     const next=Block.fromStateId(i,0).getProperties(),old=b.getProperties()
     if(next.powered===!old.powered&&Object.keys(old).every(k=>k==='powered'||old[k]===next[k])){update(p.location,i);return}}
   }
  })
  c.write('login',{...data.loginPacket,entityId:1})
  for(let cx=-1;cx<=1;cx++)for(let cz=-1;cz<=1;cz++){
   const chunk=new Chunk({minY:-64,worldHeight:384})
   for(let x=0;x<16;x++)for(let z=0;z<16;z++)chunk.setBlockStateId(new Vec3(x,63,z),data.blocksByName.stone.defaultState)
   if(cx===0&&cz===0)for(const [p] of [[lever],[button],[chest]])chunk.setBlockStateId(new Vec3(p.x,p.y,p.z),states.get(key(p)))
   c.write('map_chunk',{x:cx,z:cz,heightmaps:[],chunkData:chunk.dump(),blockEntities:[],skyLightMask:[],blockLightMask:[],emptySkyLightMask:[],emptyBlockLightMask:[],skyLight:[],blockLight:[]})
  }
  c.write('position',{teleportId:1,x:0.5,y:64,z:0.5,dx:0,dy:0,dz:0,yaw:0,pitch:0,flags:{}})
  c.write('update_health',{health:20,food:20,foodSaturation:5})
  const uuid='11111111-1111-4111-8111-111111111111'
  c.write('player_info',{action:{add_player:true,update_game_mode:true,update_latency:true},data:[{uuid,player:{name:'FixtureNear',properties:[]},gamemode:1,latency:5}]})
  for(const [id,name,x] of [[2,'player',5],[3,'cow',6],[4,'item',7]])c.write('spawn_entity',{entityId:id,objectUUID:uuid.slice(0,-1)+id,type:data.entitiesByName[name].id,x,y:64,z:3,velocity:{x:0,y:0,z:0},pitch:0,yaw:0,headPitch:0,objectData:0})
  const items=Array.from({length:46},()=>Item.toNotch(null));items[9]=Item.toNotch(new Item(data.itemsByName.oak_planks.id,7))
  c.write('window_items',{windowId:0,stateId:1,items,carriedItem:Item.toNotch(null)})
 })
 await once(server,'listening');return Object.assign(world,{port:server.socketServer.address().port,open,update,data})
}
module.exports={protocolWorld}
