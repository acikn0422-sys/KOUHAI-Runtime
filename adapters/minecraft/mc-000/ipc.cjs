'use strict'
// Capture the protocol channel before loading any third-party module.
const { Writable } = require('node:stream')
const { Console } = require('node:console')
const protocolWrite = process.stdout.write.bind(process.stdout)
process.stdout.write = process.stderr.write.bind(process.stderr)
global.console = new Console({ stdout: process.stderr, stderr: process.stderr })
const output = new Writable({ write(chunk, encoding, callback) { protocolWrite(chunk, encoding, callback) } })
process.stdout.on('error', error => output.destroy(error))
process.stderr.on('error', () => {})
// Preserve a bounded exit even if a dependency leaves a socket/timer behind.
Promise.resolve().then(() => require('./dist/main.js').main(output)).then(code => {
  process.stderr.write('', () => process.exit(code))
  setTimeout(() => process.exit(code), 250).unref()
}).catch(() => {
  console.error('[MC-001] Startup failed. Run npm run build before node ipc.cjs.')
  process.exitCode = 1
})
