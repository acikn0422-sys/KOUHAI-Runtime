'use strict'

const USAGE = 'Usage: node bot.cjs <LAN_PORT> (1–65535; new local 26.1 test world only)'

function parsePort(args) {
  if (args.length !== 1 || !/^[0-9]{1,5}$/.test(args[0])) throw new Error(USAGE)
  const port = Number(args[0])
  if (port < 1 || port > 65535) throw new Error(USAGE)
  return port
}

// No host/auth overrides: offline authentication is restricted to IPv4 loopback.
function options(port) {
  parsePort([String(port)])
  return {
    host: '127.0.0.1', port, username: 'Kouhai',
    auth: 'offline', version: '26.1', hideErrors: true
  }
}

function start(port, {
  createBot,
  log = (event, detail) => console.log(`[KOUHAI] ${event} ${JSON.stringify(detail)}`),
  signals = process,
  connectTimeoutMs = 30000,
  shutdownTimeoutMs = 3000,
  positionIntervalMs = 10000
}) {
  const config = options(port)
  let bot, stopping = false, finished = false, spawned = false, code = 0
  let connectTimer, positionTimer, shutdownTimer, lastPing = -Infinity
  let resolveDone
  const done = new Promise(resolve => { resolveDone = resolve })

  function finish() {
    if (finished) return
    finished = true
    clearTimeout(connectTimer)
    clearTimeout(shutdownTimer)
    clearInterval(positionTimer)
    signals.removeListener('SIGINT', onInterrupt)
    signals.removeListener('SIGTERM', onTerminate)
    resolveDone(code)
  }

  function stop(reason, exitCode = 0) {
    code = Math.max(code, exitCode)
    if (stopping || finished) return
    stopping = true
    clearTimeout(connectTimer)
    clearInterval(positionTimer)
    log('STOP', reason)
    shutdownTimer = setTimeout(() => {
      code = 1
      log('SHUTDOWN_TIMEOUT', 'Graceful disconnect timed out; terminating process.')
      finish()
    }, shutdownTimeoutMs)
    try {
      if (typeof bot.quit === 'function') bot.quit('MC-000 shutdown')
      else bot.end('MC-000 shutdown') // Internal plugins may not yet be injected.
    } catch (error) {
      code = 1
      log('ERROR', error.message)
      finish()
    }
  }

  function onInterrupt() { stop('SIGINT') }
  function onTerminate() { stop('SIGTERM') }
  function position() {
    const p = bot.entity?.position
    if (p) log('POSITION', { x: p.x, y: p.y, z: p.z })
  }
  function chat(message) {
    try { bot.chat(message) } catch (error) {
      log('ERROR', error.message)
      stop('Chat failed', 1)
    }
  }

  log('CONNECTING', { ...config, notice: 'Use only a NEW creative test world.' })
  try {
    bot = createBot(config)
  } catch (error) {
    code = 1
    log('ERROR', error.message)
    finish()
    return { done, stop }
  }
  signals.on('SIGINT', onInterrupt)
  signals.on('SIGTERM', onTerminate)
  connectTimer = setTimeout(() => {
    log('CONNECT_TIMEOUT', 'No spawn within 30 seconds; check version, LAN port and authentication.')
    stop('Connection timeout', 1)
  }, connectTimeoutMs)

  bot.once('spawn', () => {
    if (stopping || finished) return
    spawned = true
    clearTimeout(connectTimer)
    log('SPAWN', { username: bot.username, version: bot.version })
    position()
    positionTimer = setInterval(position, positionIntervalMs)
    chat('Senpai, I am here!')
  })
  bot.on('chat', (username, message) => {
    if (!spawned || stopping || finished || username === bot.username) return
    log('CHAT', { username, message })
    if (message === 'kouhai ping' && performance.now() - lastPing >= 2000) {
      lastPing = performance.now()
      chat('Pong! (^-^)')
    }
  })
  bot.on('kicked', reason => {
    log('KICKED', reason)
    stop('Server kicked the bot', 1)
  })
  bot.on('error', error => {
    log('ERROR', { code: error.code, message: error.message })
    stop('Connection error', 1)
  })
  bot.once('end', reason => {
    log('DISCONNECTED', reason)
    if (!stopping) code = 1
    finish()
  })
  return { done, stop }
}

async function main() {
  if (process.argv.length === 3 && process.argv[2] === '--help') {
    console.log(USAGE)
    return 0
  }
  const port = parsePort(process.argv.slice(2))
  const { createBot } = require('mineflayer')
  return start(port, { createBot }).done
}

if (require.main === module) {
  main().then(code => {
    // Flush terminal output before exiting, including a stuck dependency socket.
    process.stdout.write('', () => process.stderr.write('', () => process.exit(code)))
  }).catch(error => {
    console.error(`[KOUHAI] ERROR ${error.message}`)
    process.exitCode = 1
  })
}

module.exports = { parsePort, options, start }
