'use strict'
const { test } = require('node:test')
const assert = require('node:assert/strict')
const net = require('node:net')
const path = require('node:path')
const { spawn } = require('node:child_process')
const { once } = require('node:events')
const { createRequire } = require('node:module')
const fromMineflayer = createRequire(require.resolve('mineflayer'))
const script = path.join(__dirname, '..', 'bot.cjs')

function run(args) {
  const child = spawn(process.execPath, [script, ...args], { stdio: ['ignore', 'pipe', 'pipe'] })
  let output = ''
  child.stdout.on('data', chunk => { output += chunk })
  child.stderr.on('data', chunk => { output += chunk })
  const done = once(child, 'close').then(([code, signal]) => ({ code, signal, output }))
  return { child, done }
}

test('installed packages expose 26.1 data and protocol codecs', () => {
  assert.equal(require('mineflayer/package.json').version, '4.39.0')
  assert.equal(require('mineflayer').latestSupportedVersion, '26.1')
  const data = fromMineflayer('minecraft-data')('26.1')
  assert.equal(data.version.version, 775)
  const protocol = fromMineflayer('minecraft-protocol')
  assert.ok(protocol.supportedVersions.includes('26.1'))
  for (const state of ['handshaking', 'login', 'configuration', 'play']) {
    assert.ok(protocol.createSerializer({ state, isServer: false, version: '26.1' }))
    assert.ok(protocol.createDeserializer({ state, isServer: false, version: '26.1' }))
  }
})

test('CLI rejects invalid arguments before loading a connection', { timeout: 10000 }, async () => {
  for (const args of [[], ['65536'], ['51234', '--host=example.com']]) {
    const result = await run(args).done
    assert.equal(result.code, 1)
    assert.match(result.output, /Usage:/)
    assert.doesNotMatch(result.output, /CONNECTING/)
  }
})

test('real Mineflayer reports a refused loopback connection', { timeout: 10000 }, async t => {
  const server = net.createServer()
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const port = server.address().port
  await new Promise(resolve => server.close(resolve))
  const attempt = run([String(port)])
  t.after(() => attempt.child.kill('SIGKILL'))
  const result = await attempt.done
  assert.equal(result.code, 1)
  assert.match(result.output, /ECONNREFUSED/)
  assert.match(result.output, /DISCONNECTED/)
  assert.doesNotMatch(result.output, /\] SPAWN/)
})

for (const signal of ['SIGINT', 'SIGTERM']) {
  test(`real client sends handshake and exits on ${signal} against inert TCP fixture`, { timeout: 10000 }, async t => {
    const sockets = new Set()
    let resolveBytes
    const bytes = new Promise(resolve => { resolveBytes = resolve })
    const server = net.createServer(socket => {
      sockets.add(socket)
      socket.on('error', () => {})
      socket.once('data', resolveBytes)
    })
    t.after(() => {
      for (const socket of sockets) socket.destroy()
      server.close()
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    const attempt = run([String(server.address().port)])
    t.after(() => attempt.child.kill('SIGKILL'))
    assert.ok((await bytes).length > 0)
    attempt.child.kill(signal)
    const result = await attempt.done
    assert.equal(result.code, 0, result.output)
    assert.match(result.output, new RegExp(signal))
    assert.match(result.output, /DISCONNECTED/)
    assert.doesNotMatch(result.output, /\] SPAWN/)
  })
}
