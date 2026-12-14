'use strict'
const { spawn } = require('node:child_process')
const { EventEmitter } = require('node:events')
const path = require('node:path')
class ProcessClient {
  constructor({ args = [], preload } = {}) {
    this.frames = []; this.invalidLines = []; this.stderr = ''; this.sequence = 0
    this.events = new EventEmitter()
    this.child = spawn(process.execPath, [...(preload ? ['--require', preload] : []), path.join(__dirname, '../../ipc.cjs'), ...args], {
      stdio: ['pipe', 'pipe', 'pipe']
    })
    this.child.stdin.on('error', () => {})
    let pending = ''
    this.child.stdout.setEncoding('utf8')
    this.child.stdout.on('data', chunk => {
      pending += chunk
      let end
      while ((end = pending.indexOf('\n')) !== -1) {
        const line = pending.slice(0, end); pending = pending.slice(end + 1)
        try {
          const frame = JSON.parse(line)
          if (frame.schema_version !== 1 || !['response', 'event'].includes(frame.kind)) throw new Error('envelope')
          this.frames.push(frame); this.events.emit('frame', frame)
        } catch { this.invalidLines.push(line) }
      }
    })
    this.child.stderr.on('data', chunk => { this.stderr += chunk.toString() })
    this.done = new Promise((resolve, reject) => {
      this.child.once('error', reject)
      this.child.once('close', (code, signal) => {
        if (pending) this.invalidLines.push(pending)
        this.closed = true; this.events.emit('closed')
        resolve({ code, signal })
      })
    })
  }
  waitFor(predicate, timeout = 6000) {
    const existing = this.frames.find(predicate)
    if (existing) return Promise.resolve(existing)
    if (this.closed) return Promise.reject(new Error(`Adapter closed: ${this.stderr}`))
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timer); this.events.removeListener('frame', onFrame); this.events.removeListener('closed', onClose)
      }
      const onFrame = frame => { if (predicate(frame)) { cleanup(); resolve(frame) } }
      const onClose = () => { cleanup(); reject(new Error(`Adapter closed: ${this.stderr}`)) }
      const timer = setTimeout(() => { cleanup(); reject(new Error(`Frame timeout: ${this.stderr}`)) }, timeout)
      this.events.on('frame', onFrame); this.events.once('closed', onClose)
    })
  }
  request(method, params = {}, timeout = 6000) {
    const id = `r${++this.sequence}`
    const result = this.waitFor(f => f.kind === 'response' && f.request_id === id, timeout)
    this.child.stdin.write(JSON.stringify({ schema_version: 1, kind: 'request', request_id: id, method, params }) + '\n')
    return result
  }
}
module.exports = { ProcessClient }
