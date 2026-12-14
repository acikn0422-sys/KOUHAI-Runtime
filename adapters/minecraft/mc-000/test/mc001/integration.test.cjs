'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const net = require('node:net')
const path = require('node:path')
const { once } = require('node:events')
const { createRequire } = require('node:module')
const { spawn } = require('node:child_process')
const { ProcessClient } = require('./process-client.cjs')
const fromMineflayer = createRequire(require.resolve('mineflayer'))

function child(t, options) {
  const client = new ProcessClient(options)
  t.after(() => client.child.kill('SIGKILL'))
  return client
}
test('E: actual CLI speaks only NDJSON; dependency console/direct writes go to stderr; malformed input recovers', { timeout: 10000 }, async t => {
  const client = child(t, { preload: path.join(__dirname, 'noisy-dependency.cjs') })
  client.child.stdin.write('broken\n')
  client.child.stdin.write('x'.repeat(16385) + '\n')
  const status = await client.request('get_status')
  assert.equal(status.result.state, 'DISCONNECTED')
  assert.equal((await client.request('get_snapshot')).result.self.position, null)
  assert.equal((await client.request('move')).error.code, 'PERMISSION_DENIED')
  assert.equal((await client.request('connect', { port: 1234, test_world: true, host: 'example.com' })).error.code, 'INVALID_PARAMS')
  assert.equal((await client.request('shutdown')).ok, true)
  assert.equal((await client.done).code, 0)
  assert.deepEqual(client.invalidLines, [])
  assert.match(client.stderr, /dependency console log/)
  assert.match(client.stderr, /dependency direct stdout/)
  assert.equal(client.frames.filter(f => f.error?.code === 'INVALID_JSON').length, 1)
  assert.equal(client.frames.filter(f => f.error?.code === 'INPUT_TOO_LONG').length, 1)
})

test('E: help and bad arguments never contaminate stdout or connect', { timeout: 10000 }, async t => {
  for (const args of [['--help'], ['1234'], ['--host=example.com']]) {
    const client = child(t, { args })
    const result = await client.done
    assert.equal(result.code, args[0] === '--help' ? 0 : 1)
    assert.equal(client.frames.length, 0)
    assert.deepEqual(client.invalidLines, [])
    assert.match(client.stderr, /Usage:/)
  }
})

test('E: real Mineflayer refused connection settles once and IPC remains usable for status/shutdown', { timeout: 10000 }, async t => {
  const server = net.createServer(); server.listen(0, '127.0.0.1'); await once(server, 'listening')
  const port = server.address().port
  await new Promise(resolve => server.close(resolve))
  const client = child(t)
  const result = await client.request('connect', { port, test_world: true })
  assert.equal(result.error.code, 'CONNECT_FAILED')
  assert.match(result.error.message, /ECONNREFUSED/)
  const status = await client.request('get_status')
  assert.equal(status.result.state, 'FAILED'); assert.equal(status.result.session_id, null)
  assert.equal((await client.request('get_snapshot')).result.self.position, null)
  await client.request('shutdown')
  assert.equal((await client.done).code, 0)
  assert.equal(client.frames.filter(f => f.request_id === result.request_id).length, 1)
  assert.deepEqual(client.invalidLines, [])
})

test('E: early cancellation before plugin injection and broken stdout are bounded', { timeout: 10000 }, async t => {
  const sockets = new Set()
  const server = net.createServer(socket => { sockets.add(socket); socket.on('error', () => {}); socket.on('close', () => sockets.delete(socket)) })
  t.after(() => { for (const socket of sockets) socket.destroy(); server.close() })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  const client = child(t)
  const connecting = client.request('connect', { port: server.address().port, test_world: true })
  const stop = client.request('disconnect')
  assert.equal((await connecting).error.code, 'CANCELLED')
  assert.equal((await stop).ok, true)
  client.child.stdout.destroy()
  client.child.stdin.write('{"schema_version":1,"kind":"request","request_id":"broken-pipe","method":"get_status"}\n')
  assert.equal((await client.done).code, 1)
})

test('E: real socket that refuses graceful close is destroyed at the disconnect deadline', { timeout: 10000 }, async t => {
  const sockets = new Set()
  let receive
  const bytes = new Promise(resolve => { receive = resolve })
  const server = net.createServer({ allowHalfOpen: true }, socket => {
    sockets.add(socket); socket.on('error', () => {}); socket.once('data', receive)
  })
  t.after(() => { for (const socket of sockets) socket.destroy(); server.close() })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  const client = child(t)
  const connecting = client.request('connect', { port: server.address().port, test_world: true })
  await bytes
  const response = await client.request('disconnect')
  assert.equal(response.error?.code, 'DISCONNECT_TIMEOUT')
  assert.equal((await connecting).error.code, 'CANCELLED')
  assert.equal((await client.request('get_status')).result.state, 'FAILED')
  await client.request('shutdown'); assert.equal((await client.done).code, 0)
})

for (const ending of ['SIGINT', 'SIGTERM', 'EOF', 'shutdown']) {
  test(`E: actual 26.1 handshake against inert TCP fixture; ${ending} cancels promptly without a ghost connection`, { timeout: 10000 }, async t => {
    const sockets = new Set()
    let received
    const bytes = new Promise(resolve => { received = resolve })
    const server = net.createServer(socket => {
      sockets.add(socket); socket.on('error', () => {}); socket.once('data', received)
      socket.on('close', () => sockets.delete(socket))
    })
    t.after(() => { for (const socket of sockets) socket.destroy(); server.close() })
    server.listen(0, '127.0.0.1'); await once(server, 'listening')
    const client = child(t)
    const result = client.request('connect', { port: server.address().port, test_world: true })
    assert.ok((await bytes).length > 0)
    const start = Date.now()
    if (ending === 'EOF') client.child.stdin.end()
    else if (ending === 'shutdown') assert.equal((await client.request('shutdown')).ok, true)
    else client.child.kill(ending)
    assert.equal((await result).error.code, 'CANCELLED')
    assert.equal((await client.done).code, 0)
    assert.ok(Date.now() - start < 5000)
    assert.equal(sockets.size, 0)
    assert.deepEqual(client.invalidLines, [])
  })
}

test('E: real Mineflayer over synthetic 26.1 protocol server: READY, perception, chat, departure, kick and reconnect', { timeout: 20000 }, async t => {
  const mc = fromMineflayer('minecraft-protocol')
  const data = fromMineflayer('minecraft-data')('26.1')
  const nbt = fromMineflayer('prismarine-nbt')
  const server = mc.createServer({ host: '127.0.0.1', port: 0, version: '26.1', 'online-mode': false, hideErrors: true })
  const errors = [], messages = [], clients = []
  server.on('error', error => errors.push(error.message))
  server.on('connection', c => c.on('error', error => errors.push(error.message)))
  t.after(() => {
    for (const c of clients) c.socket.destroy()
    server.close()
  })
  const near = '11111111-1111-4111-8111-111111111111'
  const far = '22222222-2222-4222-8222-222222222222'
  server.on('playerJoin', c => {
    clients.push(c)
    c.write('login', { ...data.loginPacket, entityId: 1 })
    c.write('position', { teleportId: 1, x: -1.5, y: 64, z: 2, dx: 0, dy: 0, dz: 0, yaw: 90, pitch: 0, flags: {} })
    c.write('update_health', { health: 18, food: 17, foodSaturation: 3 })
    c.write('player_info', { action: { add_player: true, update_game_mode: true, update_latency: true }, data: [
      { uuid: near, player: { name: 'FixtureNear', properties: [] }, gamemode: 1, latency: 5 },
      { uuid: far, player: { name: 'FixtureFar', properties: [] }, gamemode: 1, latency: 10 }
    ] })
    c.write('spawn_entity', { entityId: 2, objectUUID: near, type: data.entitiesByName.player.id,
      x: -1.5, y: 64, z: 5, velocity: { x: 0, y: 0, z: 0 }, pitch: 0, yaw: 0, headPitch: 0, objectData: 0 })
    c.write('system_chat', { content: nbt.comp({ text: nbt.string('<FixtureNear> hello fixture') }), isActionBar: false })
    c.on('chat_message', packet => { messages.push(packet.message) })
  })
  await once(server, 'listening')
  const client = child(t), port = server.socketServer.address().port
  const connected = await client.request('connect', { port, test_world: true })
  assert.equal(connected.ok, true, JSON.stringify(connected))
  assert.equal(connected.result.state, 'READY')
  await client.waitFor(f => f.event === 'chat_received' && f.data.message === 'hello fixture')
  const snapshot = (await client.request('get_snapshot')).result
  assert.deepEqual(snapshot.self.position, { x: -1.5, y: 64, z: 2 })
  assert.equal(snapshot.self.dimension, 'overworld')
  assert.equal(snapshot.self.vitals.health, 18); assert.equal(snapshot.self.vitals.food, 17)
  assert.equal(snapshot.players.online_players.length, 2)
  assert.equal(snapshot.players.visible_players.length, 1)
  assert.equal(snapshot.players.visible_players[0].distance, 3)
  const messageReceived = once(clients[0], 'chat_message')
  const chat = await client.request('send_chat', { session_id: connected.result.session_id, message: 'Hello fixture' })
  assert.equal(chat.ok, true); await messageReceived
  assert.deepEqual(messages, ['Hello fixture'])
  clients[0].write('entity_destroy', { entityIds: [2] })
  clients[0].write('player_remove', { players: [near] })
  await client.waitFor(f => f.event === 'player_left')
  const players = (await client.request('get_players')).result
  assert.equal(players.online_players.length, 1); assert.equal(players.visible_players.length, 0)
  clients[0].end('fixture kick')
  await client.waitFor(f => f.event === 'connection_state' && f.data.state === 'FAILED')
  const failed = (await client.request('get_status')).result
  assert.equal(failed.last_error.code, 'KICKED')
  assert.equal((await client.request('get_snapshot')).result.self.position, null)
  const reconnected = await client.request('connect', { port, test_world: true })
  assert.equal(reconnected.ok, true)
  assert.notEqual(reconnected.result.session_id, connected.result.session_id)
  assert.equal((await client.request('send_chat', { session_id: connected.result.session_id, message: 'stale' })).error.code, 'CONFLICT')
  await client.request('disconnect')
  assert.equal((await client.request('get_players')).result.online_players, null)
  await client.request('shutdown')
  assert.equal((await client.done).code, 0)
  assert.deepEqual(client.invalidLines, [])
  assert.deepEqual(errors, [])
  // Exercise the same user-facing probe against this synthetic server, not a real world.
  const probe = spawn(process.execPath, [path.join(__dirname, '../../tools/verify-lan.cjs'), String(port), '--confirm-test-world'])
  t.after(() => probe.kill('SIGKILL'))
  let output = '', stderr = ''
  probe.stdout.on('data', chunk => { output += chunk })
  probe.stderr.on('data', chunk => { stderr += chunk })
  const [exitCode] = await once(probe, 'close')
  assert.equal(exitCode, 0, stderr)
  assert.equal(JSON.parse(output).automated_probe, 'PASS')
})
