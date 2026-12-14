'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { Writable } = require('node:stream')
const { setTimeout: delay } = require('node:timers/promises')
const { ConnectionManager, assertTransition, connectionOptions, validateChat } = require('../../dist/connection.js')
const { EventNormalizer, eventFrame } = require('../../dist/events.js')
const { LineDecoder, parseRequest, MAX_INPUT_BYTES } = require('../../dist/protocol.js')
const { JsonOutput } = require('../../dist/output.js')
const { options: legacyOptions } = require('../../bot.cjs')
const { managerFixture, ipcFixture, request, turn } = require('./fixtures.cjs')
const code = expected => error => error.code === expected

test('A: locked MC-000 transport options and explicit transition graph', () => {
  assert.deepEqual(connectionOptions(1234), { ...legacyOptions(1234), logErrors: false, respawn: false })
  for (const p of [0, 65536, NaN, '1234', 1.5]) assert.throws(() => connectionOptions(p), code('INVALID_PARAMS'))
  for (const [from, to] of [['DISCONNECTED', 'READY'], ['READY', 'CONNECTING'], ['FAILED', 'READY'], ['STOPPING', 'CONNECTING']]) {
    assert.throws(() => assertTransition(from, to), /Illegal transition/)
  }
  assert.doesNotThrow(() => assertTransition('READY', 'SPAWNED'))
})

test('A/B: spawn is not READY until real position and dimension; unknowns are null', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const pending = f.manager.connect(1234), bot = f.bots[0]
  assert.equal(f.manager.snapshot().self.position, null)
  assert.equal(f.manager.snapshot().self.vitals.health, null)
  bot.emit('spawn')
  assert.equal(f.manager.state, 'SPAWNED')
  bot.game.dimension = 'overworld'; bot.emit('game')
  assert.equal(f.manager.state, 'SPAWNED')
  bot.emit('forcedMove')
  const result = await pending
  assert.equal(result.state, 'READY')
  assert.deepEqual(f.events.filter(e => e.event === 'connection_state').map(e => e.data.state), ['CONNECTING', 'SPAWNED', 'READY'])
  assert.equal(f.manager.snapshot().self.position.x, -1.5)
  assert.equal(f.manager.snapshot().self.yaw, 0.5)
  assert.match(f.manager.snapshot().captured_at, /Z$/)
})

test('A: concurrent connect joins one attempt, conflicting port rejected, repeated READY connect is idempotent', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234)
  assert.equal(f.manager.connect(1234), p)
  assert.throws(() => f.manager.connect(1235), code('CONFLICT'))
  f.bots[0].ready(); const first = await p
  const second = await f.manager.connect(1234)
  assert.equal(first.session_id, second.session_id)
  assert.equal(f.bots.length, 1)
})

test('A/B: cancellation settles once, clears data/listeners, ignores retired events across reconnect', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234), old = f.bots[0], oldId = f.manager.sessionId
  const rejection = assert.rejects(p, code('CANCELLED'))
  await Promise.all([f.manager.disconnect(), f.manager.disconnect(), rejection])
  assert.equal(old.quits, 1)
  assert.equal(f.manager.snapshot().self.position, null)
  assert.equal(f.manager.players().online_players, null)
  assert.deepEqual(old.eventNames(), ['error'])
  const next = f.manager.connect(1234)
  old.emit('spawn'); old.emit('health'); old.emit('error', new Error('late')); old.emit('end')
  assert.equal(f.manager.state, 'CONNECTING')
  f.bots[1].ready(); await next
  assert.notEqual(f.manager.sessionId, oldId)
})

for (const [event, expected] of [['error', 'CONNECT_FAILED'], ['kicked', 'KICKED'], ['end', 'CONNECTION_LOST']]) {
  test(`A: ${event} before and after READY cleans transport and reaches FAILED`, async t => {
    const f = managerFixture(); t.after(() => f.manager.shutdown())
    let p = f.manager.connect(1234)
    f.bots[0].emit(event, new Error('fixture'))
    await assert.rejects(p, code(expected))
    assert.equal(f.manager.state, 'FAILED')
    assert.equal(f.manager.sessionId, null)
    p = f.manager.connect(1234); f.bots[1].ready(); await p
    f.bots[1].emit(event, 'fixture')
    assert.equal(f.manager.state, 'FAILED')
    assert.equal(f.manager.snapshot().self.position, null)
    assert.equal(f.manager.status().last_error.code, expected)
  })
}

test('A: factory exceptions, early end fallback, bounded connect/quit timeouts and quit exceptions', async () => {
  const fail = new ConnectionManager(() => { throw new Error('factory') })
  await assert.rejects(fail.connect(1234), code('CONNECT_FAILED'))
  assert.equal(fail.state, 'FAILED'); await fail.shutdown()
  const f = managerFixture({ connectTimeoutMs: 10, stopTimeoutMs: 10 })
  const p = f.manager.connect(1234)
  f.bots[0].quit = () => {}
  await assert.rejects(p, code('CONNECT_TIMEOUT'))
  await assert.rejects(f.manager.disconnect(), code('CONNECT_TIMEOUT'))
  assert.ok(f.bots[0].destroyed > 0)
  assert.equal(f.manager.state, 'FAILED')
  const next = f.manager.connect(1234); f.bots[1].ready(); await next
  f.bots[1].quit = () => {}
  await assert.rejects(f.manager.disconnect(), code('DISCONNECT_TIMEOUT'))
  const third = f.manager.connect(1234); f.bots[2].ready(); await third
  f.bots[2].quit = () => { throw new Error('quit') }
  await assert.rejects(f.manager.disconnect(), code('CONNECT_FAILED'))
  const fourth = f.manager.connect(1234)
  f.bots[3].quit = undefined
  f.bots[3].end = () => f.bots[3].emit('end')
  await f.manager.disconnect(); await assert.rejects(fourth, code('CANCELLED'))
  await f.manager.shutdown()
})

test('A: shutdown is terminal, bounded and idempotent', async () => {
  const f = managerFixture()
  const p = f.manager.connect(1234)
  const close = f.manager.shutdown()
  assert.equal(f.manager.shutdown(), close)
  await close; await assert.rejects(p, code('CANCELLED'))
  assert.equal(f.manager.state, 'DISCONNECTED')
  assert.equal(f.manager.status().shutting_down, true)
  assert.throws(() => f.manager.connect(1234), code('SHUTTING_DOWN'))
})

test('B: online roster differs from tracked players/entities; snapshots are detached; entityGone ordering', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234), bot = f.bots[0]; bot.ready(); await p
  bot.emit('playerJoined', { username: 'Far', uuid: 'far' })
  bot.emit('playerJoined', { username: 'Near', uuid: 'near', ping: NaN })
  const entity = { id: 2, type: 'player', username: 'Near', position: { x: -1.5, y: 64, z: 5 } }
  bot.emit('entitySpawn', entity)
  bot.emit('entitySpawn', { id: 3, type: 'animal', name: 'cow', position: { x: 1, y: 64, z: 2 } })
  const before = f.manager.players()
  assert.equal(before.online_players.length, 2)
  assert.equal(before.visible_players.length, 1)
  assert.equal(before.visible_entities.length, 1)
  assert.equal(before.visible_players[0].distance, 3)
  assert.equal(before.online_players[1].ping_ms, null)
  assert.equal(Object.hasOwn(before.online_players[0], 'position'), false)
  entity.position.z = 10
  assert.equal(before.visible_players[0].position.z, 5)
  bot.emit('entityGone', entity) // Mineflayer emits before deleting from its own map.
  assert.equal(f.manager.players().visible_players.length, 0)
  assert.equal(f.manager.players().online_players.length, 2)
  bot.emit('playerLeft', { username: 'Near' })
  assert.equal(f.manager.players().online_players.length, 1)
})

test('B: dimension/respawn clears stale pose/entities and requires a fresh spawn; death invalidates readiness', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234), bot = f.bots[0]; bot.ready(); await p
  bot.emit('entitySpawn', { id: 7, name: 'cow', position: { x: 1, y: 2, z: 3 } })
  bot.game.dimension = 'the_nether'; bot.emit('game'); bot.emit('respawn')
  assert.equal(f.manager.state, 'SPAWNED')
  assert.equal(f.manager.snapshot().self.position, null)
  assert.equal(f.manager.players().visible_entities, null)
  bot.emit('forcedMove'); assert.equal(f.manager.state, 'SPAWNED')
  bot.emit('spawn'); assert.equal(f.manager.state, 'READY')
  assert.deepEqual(f.manager.players().visible_entities, [])
  bot.health = 0; bot.emit('health'); bot.emit('death')
  assert.equal(f.manager.state, 'SPAWNED')
  assert.equal(f.manager.snapshot().self.vitals.health, 0)
  assert.equal(f.manager.snapshot().self.position, null)
})

test('B: non-finite values stay null and projection truncation is explicit', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234), bot = f.bots[0]; bot.ready(); await p
  bot.entity.yaw = NaN; bot.entity.position.x = Infinity; bot.food = NaN; bot.emit('health')
  const snapshot = f.manager.snapshot()
  assert.equal(snapshot.self.position, null); assert.equal(snapshot.self.yaw, null)
  assert.equal(snapshot.self.vitals.food, null)
  for (let i = 0; i < 600; i++) {
    bot.emit('playerJoined', { username: `p${i}` })
    bot.emit('entitySpawn', { id: i + 2, type: 'animal' })
  }
  const players = f.manager.players()
  assert.equal(players.online_total, 600); assert.equal(players.online_players.length, 256)
  assert.equal(players.online_truncated, true)
  assert.equal(players.visible_total, 600); assert.equal(players.visible_entities.length, 512)
  assert.equal(players.visible_truncated, true)
})

test('C: position and health coalesce, bursts report drops, closed sessions emit nothing', () => {
  let now = 0
  const frames = [], events = new EventNormalizer('s', (event, data) => frames.push({ event, data }), () => now, 10000)
  try {
    for (let i = 0; i < 100; i++) events.publish('position_changed', { x: i })
    assert.equal(frames.length, 1)
    now = 999; events.flush(); assert.equal(frames.length, 1)
    now = 1000; events.flush(); assert.equal(frames[1].data.x, 99)
    for (let i = 0; i < 100; i++) events.publish('health_changed', { health: i })
    now = 1250; events.flush()
    assert.equal(frames.filter(f => f.event === 'health_changed').length, 2)
    for (let i = 0; i < 100; i++) events.publish('chat_received', { message: 'x' })
    assert.ok(frames.length <= 21)
    now = 2000; events.flush()
    assert.ok(frames.find(f => f.event === 'events_dropped').data.count > 0)
    events.close(); const count = frames.length
    events.publish('chat_received', {}); now = 3000; events.flush()
    assert.equal(frames.length, count)
    const frame = eventFrame('a', {}, 's')
    assert.equal(frame.kind, 'event'); assert.ok(frame.event_id); assert.equal(frame.schema_version, 1)
  } finally { events.close() }
})

test('C: tick and stationary samples produce no flood, changed pose emits latest, teardown removes timers', async t => {
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  const p = f.manager.connect(1234), bot = f.bots[0]; bot.ready(); await p
  for (let i = 0; i < 1000; i++) { bot.emit('physicsTick'); bot.emit('move') }
  await delay(300)
  assert.equal(f.events.filter(e => e.event === 'position_changed').length, 1)
  const before = f.events.length
  await f.manager.disconnect(); bot.emit('chat', 'x', 'ignored')
  await delay(300)
  assert.equal(f.events.length, before + 2)
})

test('D: chat validates text/commands, rate limit survives reconnect, acceptance is not delivery', async t => {
  for (const value of ['', ' ', 2, 'x'.repeat(257), '\nhi', 'hi\u0000', '\u2028', '\ud800', '\u00a7a']) {
    assert.throws(() => validateChat(value), code('INVALID_PARAMS'))
  }
  for (const value of ['/op Kouhai', '  /say hi', '\u2003/give x']) assert.throws(() => validateChat(value), code('PERMISSION_DENIED'))
  validateChat('你好 👋'); validateChat('x'.repeat(256))
  const f = managerFixture(); t.after(() => f.manager.shutdown())
  assert.throws(() => f.manager.sendChat('hi'), code('NOT_READY'))
  let p = f.manager.connect(1234); f.bots[0].ready(); await p
  assert.equal(f.manager.sendChat('hi').delivery_confirmed, false)
  assert.throws(() => f.manager.sendChat('again'), code('RATE_LIMITED'))
  await f.manager.disconnect(); p = f.manager.connect(1234); f.bots[1].ready(); await p
  assert.throws(() => f.manager.sendChat('again'), code('RATE_LIMITED'))
  f.advance(2000); f.manager.sendChat('你好 👋')
  f.advance(2000); f.bots[1].chat = () => { throw new Error('chat') }
  assert.throws(() => f.manager.sendChat('hi'), code('CHAT_FAILED'))
})

test('D: request schema rejects overrides, action methods, bad IDs and wrong protocol versions', () => {
  assert.equal(parseRequest(request('a', 'get_status')).method, 'get_status')
  assert.throws(() => parseRequest({ ...request('a', 'get_status'), schema_version: 2 }), code('UNSUPPORTED_SCHEMA'))
  assert.throws(() => parseRequest(request('bad id', 'get_status')), code('INVALID_REQUEST'))
  for (const method of ['move', 'dig', 'place_block', 'attack', 'setControlState', 'command']) {
    assert.throws(() => parseRequest(request('a', method)), code('PERMISSION_DENIED'))
  }
  for (const params of [{ port: 1234 }, { port: 1234, test_world: true, host: 'example.com' }, { port: '1234', test_world: true }]) {
    assert.throws(() => parseRequest(request('a', 'connect', params)), code('INVALID_PARAMS'))
  }
  assert.throws(() => parseRequest(request('a', 'send_chat', { message: 'hi' })), code('INVALID_PARAMS'))
  assert.throws(() => parseRequest(request('a', 'get_status', null)), code('INVALID_PARAMS'))
  assert.throws(() => parseRequest(request('a', 'bogus')), code('UNKNOWN_METHOD'))
})

test('D: byte framing handles split UTF-8, CRLF, multiple frames, oversize discard, bad JSON/UTF-8 and EOF', () => {
  const frames = [], errors = [], decoder = new LineDecoder(v => frames.push(v), e => errors.push(e.code))
  const bytes = Buffer.from(JSON.stringify({ text: '你好👋' }) + '\r\n{}\n')
  for (const byte of bytes) decoder.push(Buffer.from([byte]))
  assert.deepEqual(frames, [{ text: '你好👋' }, {}])
  decoder.push(Buffer.alloc(MAX_INPUT_BYTES + 1, 120)); decoder.push(Buffer.from('rest\n{}\n'))
  decoder.push(Buffer.from([0xff, 10])); decoder.push(Buffer.from('broken\n\n'))
  decoder.push(Buffer.from('{"last":true}')); decoder.end()
  assert.deepEqual(errors, ['INPUT_TOO_LONG', 'INVALID_JSON', 'INVALID_JSON', 'INVALID_JSON'])
  assert.deepEqual(frames.at(-1), { last: true })
})

test('D: pending connect does not block reads or disconnect; each accepted request gets one response', async t => {
  const f = ipcFixture(); t.after(() => f.server.close())
  f.send('c', 'connect', { port: 1234, test_world: true })
  f.send('s', 'get_status'); f.send('p', 'get_snapshot'); f.send('d', 'disconnect')
  await turn()
  assert.deepEqual(f.responses().map(r => r.request_id).sort(), ['c', 'd', 'p', 's'])
  assert.equal(f.responses().find(r => r.request_id === 'c').error.code, 'CANCELLED')
  assert.equal(f.responses().find(r => r.request_id === 's').result.state, 'CONNECTING')
  assert.equal(f.bots[0].quits, 1)
})

test('D: duplicate IDs cannot replay chat, stale sessions rejected, shutdown blocks following requests', async t => {
  const f = ipcFixture(); t.after(() => f.server.close())
  f.send('c', 'connect', { port: 1234, test_world: true }); f.bots[0].ready(); await turn()
  const sid = f.server.manager.sessionId
  f.send('chat', 'send_chat', { session_id: sid, message: 'hi' })
  await turn()
  f.send('chat', 'send_chat', { session_id: sid, message: 'hi' })
  f.send('stale', 'send_chat', { session_id: 'old', message: 'hi' })
  await turn()
  assert.equal(f.bots[0].chats.length, 1)
  assert.equal(f.responses().filter(r => r.request_id === 'chat')[1].error.code, 'DUPLICATE_REQUEST_ID')
  assert.equal(f.responses().find(r => r.request_id === 'stale').error.code, 'CONFLICT')
  f.send('quit', 'shutdown'); f.send('late', 'get_status')
  assert.equal(await f.server.done, 0)
  assert.equal(f.responses().find(r => r.request_id === 'quit').ok, true)
  assert.equal(f.responses().find(r => r.request_id === 'late').error.code, 'SHUTTING_DOWN')
  assert.equal(f.signals.listenerCount('SIGINT'), 0)
})

test('D: pending cap reserves disconnect/shutdown and every overflow is explicit', async t => {
  const f = ipcFixture(); t.after(() => f.server.close())
  for (let i = 0; i < 40; i++) f.send(`c${i}`, 'connect', { port: 1234, test_world: true })
  f.send('safe', 'disconnect')
  await turn()
  assert.equal(f.responses().length, 41)
  assert.equal(f.responses().filter(r => r.error?.code === 'BUSY').length, 8)
  assert.equal(f.responses().find(r => r.request_id === 'safe').ok, true)
  assert.equal(f.bots.length, 1)
})

test('D: EOF and repeated signals cancel an in-flight connect and flush all responses', async () => {
  for (const end of ['eof', 'SIGINT', 'SIGTERM']) {
    const f = ipcFixture()
    f.send('c', 'connect', { port: 1234, test_world: true })
    if (end === 'eof') f.input.end()
    else { f.signals.emit(end); f.signals.emit(end) }
    assert.equal(await f.server.done, 0)
    assert.equal(f.responses().length, 1)
    assert.equal(f.responses()[0].error.code, 'CANCELLED')
    assert.equal(f.bots[0].quits, 1)
  }
})

test('D: output buffering is bounded, stalled/broken writers fail, successful output flushes', async () => {
  let failures = 0
  const stuck = new Writable({ write() {} })
  const channel = new JsonOutput(stuck, () => failures++, 100, 20)
  channel.write({ a: 'x'.repeat(80) }); channel.write({ a: 'x'.repeat(80) })
  assert.equal(await channel.flush(), false); assert.equal(failures, 1)
  const stall = new JsonOutput(new Writable({ write() {} }), () => failures++, 100, 10)
  stall.write({ a: 1 }); assert.equal(await stall.flush(100), false)
  assert.equal(failures, 2)
  const broken = new JsonOutput(new Writable({ write(_b, _e, cb) { cb(new Error('broken')) } }), () => failures++)
  broken.write({ a: 1 }); await turn(); assert.equal(await broken.flush(), false)
  assert.equal(failures, 3)
})

test('D: request rate and lifetime frame limits are explicit, with no evicted-ID replay', async t => {
  const f = ipcFixture(); t.after(() => f.server.close())
  for (let i = 0; i < 150; i++) {
    f.send(`rate${i}`, 'get_status')
    await turn()
  }
  assert.ok(f.responses().some(r => r.error?.code === 'RATE_LIMITED'))
  f.send('rate0', 'get_status'); await turn()
  assert.equal(f.responses().at(-1).error.code, 'DUPLICATE_REQUEST_ID')
  // Malformed frames also count toward the bounded lifetime budget.
  // Let writes drain so this exercises the frame limit, not the separate output cap.
  for (let i = 151; i < 10000; i++) {
    f.input.write('broken\n')
    if (i % 100 === 0) await turn()
  }
  f.send('over-limit', 'get_status')
  assert.equal(await f.server.done, 1)
  assert.equal(f.responses().length, 10001)
  assert.equal(f.responses().at(-1).error.code, 'REQUEST_LIMIT')
  assert.equal(f.server.manager.state, 'DISCONNECTED')
})
