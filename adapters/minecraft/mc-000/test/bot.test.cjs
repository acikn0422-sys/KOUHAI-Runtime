'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const { parsePort, options, start } = require('../bot.cjs')

function fixture(overrides = {}) {
  const bot = new EventEmitter()
  Object.assign(bot, {
    username: 'Kouhai', version: '26.1',
    entity: { position: { x: -1.5, y: 64, z: 2 } },
    chat: message => chats.push(message),
    quit: () => { quits++; bot.emit('end', 'quit') }
  })
  const signals = new EventEmitter(), logs = [], chats = []
  let quits = 0
  const session = start(51234, {
    createBot: config => { assert.deepEqual(config, options(51234)); return bot },
    signals, log: (...args) => logs.push(args), ...overrides
  })
  return { bot, signals, logs, chats, session, quits: () => quits }
}

test('strict port parsing and immutable loopback/offline configuration', () => {
  for (const args of [[], ['0'], ['65536'], ['-1'], ['1.5'], ['1e3'], ['0x50'], [' 80'], ['80x'], ['80', 'example.com']]) {
    assert.throws(() => parsePort(args))
  }
  assert.equal(parsePort(['1']), 1)
  assert.equal(parsePort(['65535']), 65535)
  assert.deepEqual(options(51234), {
    host: '127.0.0.1', port: 51234, username: 'Kouhai',
    auth: 'offline', version: '26.1', hideErrors: true
  })
})

test('spawn logs position; exact ping replies once; self, commands and bursts ignored', async () => {
  const f = fixture()
  f.bot.emit('spawn')
  f.bot.emit('chat', 'Kouhai', 'kouhai ping')
  f.bot.emit('chat', 'Senpai', '/op Kouhai')
  f.bot.emit('chat', 'Senpai', 'kouhai ping')
  f.bot.emit('chat', 'Senpai', 'kouhai ping')
  assert.deepEqual(f.chats, ['Senpai, I am here!', 'Pong! (^-^)'])
  assert.deepEqual(f.logs.find(([event]) => event === 'POSITION')[1], { x: -1.5, y: 64, z: 2 })
  f.signals.emit('SIGINT')
  assert.equal(await f.session.done, 0)
  assert.equal(f.quits(), 1)
  assert.equal(f.signals.listenerCount('SIGINT'), 0)
})

for (const event of ['error', 'kicked', 'end']) {
  test(`${event} is logged and exits nonzero`, async () => {
    const f = fixture()
    f.bot.emit(event, event === 'error' ? new Error('test failure') : 'test reason')
    assert.equal(await f.session.done, 1)
    assert.ok(f.logs.some(([name]) => name === ({ error: 'ERROR', kicked: 'KICKED', end: 'DISCONNECTED' })[event]))
  })
}

test('SIGTERM before spawn is safe and repeated stop is idempotent', async () => {
  const f = fixture()
  f.signals.emit('SIGTERM')
  f.session.stop('again')
  f.bot.emit('spawn')
  assert.equal(await f.session.done, 0)
  assert.equal(f.quits(), 1)
  assert.deepEqual(f.chats, [])
})

test('connection timeout and unresponsive quit are bounded', async () => {
  const f = fixture({ connectTimeoutMs: 10, shutdownTimeoutMs: 10 })
  f.bot.quit = () => {}
  assert.equal(await f.session.done, 1)
  assert.ok(f.logs.some(([event]) => event === 'CONNECT_TIMEOUT'))
  assert.ok(f.logs.some(([event]) => event === 'SHUTDOWN_TIMEOUT'))
})

test('synchronous createBot failure is reported', async () => {
  const session = start(51234, { createBot: () => { throw new Error('unsupported version') }, log: () => {} })
  assert.equal(await session.done, 1)
})
