import type { WorldConfig } from './world-config.js'
import type { Readable, Writable } from 'node:stream'
import type { EventEmitter } from 'node:events'
import { performance } from 'node:perf_hooks'
import { ConnectionManager } from './connection.js'
import type { DriverFactory } from './navigation-driver.js'
import { eventFrame } from './events.js'
import { JsonOutput } from './output.js'
import { LineDecoder, MAX_PENDING, MAX_REQUESTS, parseRequest, requestId, type Request } from './protocol.js'
import { AdapterError, type BotFactory, type Json, type Permission, errorData, timestamp } from './types.js'

export class IpcServer {
  readonly manager: ConnectionManager
  readonly done: Promise<number>
  private resolveDone!: (code: number) => void
  private readonly output: JsonOutput
  private readonly decoder: LineDecoder
  private readonly seen = new Set<string>()
  private readonly tasks = new Set<Promise<void>>()
  private totalFrames = 0
  private windowStart = performance.now()
  private windowCount = 0
  private closing = false
  private finishPromise?: Promise<void>
  private exitCode = 0
  constructor(private readonly input: Readable, output: Writable, factory: BotFactory,
    private readonly signals?: EventEmitter, settings?: { connectTimeoutMs: number; stopTimeoutMs: number }, driverFactory?: DriverFactory, worldSettings?: WorldConfig) {
    this.done = new Promise(resolve => { this.resolveDone = resolve })
    this.output = new JsonOutput(output, () => { void this.close(1) })
    this.manager = new ConnectionManager(factory, (event, data, sessionId) => {
      this.output.write(eventFrame(event, data, sessionId))
    }, settings, undefined, driverFactory, worldSettings)
    this.decoder = new LineDecoder(value => this.receive(value), error => {
      if (this.closing) return
      this.respond(null, this.manager.sessionId, undefined, error)
      this.countFrame()
    })
    input.on('data', this.onData)
    input.once('end', this.onEnd)
    input.once('error', this.onInputError)
    input.once('close', this.onInputClose)
    signals?.on('SIGINT', this.onSignal)
    signals?.on('SIGTERM', this.onSignal)
  }
  private readonly onData = (chunk: Buffer | string) => this.decoder.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk))
  private readonly onEnd = () => { this.decoder.end(); void this.close() }
  private readonly onInputError = () => { void this.close(1) }
  private readonly onInputClose = () => { void this.close() }
  private readonly onSignal = () => { void this.close() }
  private countFrame(): boolean {
    this.totalFrames++
    if (this.totalFrames > MAX_REQUESTS) {
      void this.close(1)
      return false
    }
    return true
  }
  private receive(value: unknown): void {
    const id = requestId(value)
    let originSession = this.manager.sessionId
    try {
      if (!this.countFrame()) throw new AdapterError('REQUEST_LIMIT', 'Process frame limit reached; restart adapter')
      const request = parseRequest(value)
      if (this.closing || this.manager.shuttingDown) throw new AdapterError('SHUTTING_DOWN', 'Adapter is shutting down')
      if (this.seen.has(request.request_id)) throw new AdapterError('DUPLICATE_REQUEST_ID', 'request_id was already used in this process')
      this.seen.add(request.request_id)
      const safety = request.method === 'disconnect' || request.method === 'shutdown' || ['stop_movement', 'stop_interaction'].includes(request.method)
      const now = performance.now()
      if (now - this.windowStart >= 1000) { this.windowStart = now; this.windowCount = 0 }
      if (!safety && ++this.windowCount > 100) throw new AdapterError('RATE_LIMITED', 'Request limit: 100 per second')
      if (!safety && this.tasks.size >= MAX_PENDING) throw new AdapterError('BUSY', 'Too many pending requests')
      // A synchronous emergency stop never waits for the async request slots.
      if (!['stop_movement', 'stop_interaction'].includes(request.method) && this.tasks.size >= MAX_PENDING + 2) throw new AdapterError('BUSY', 'Safety request slots are already in use')
      const operation = this.dispatch(request)
      originSession ??= this.manager.sessionId
      const task = Promise.resolve(operation).then(
        result => this.respond(id, originSession, result),
        error => this.respond(id, originSession, undefined, error)
      ).finally(() => {
        this.tasks.delete(task)
        if (request.method === 'shutdown') void this.close()
      })
      this.tasks.add(task)
    } catch (error) { this.respond(id, originSession, undefined, error) }
  }
  private dispatch(request: Request): Json | Promise<Json> {
    switch (request.method) {
      case 'get_block': case 'find_blocks': case 'get_look_target': case 'get_entities': case 'resolve_object':
      case 'get_inventory': case 'inspect_container': case 'interact_block': case 'get_interaction_status': case 'stop_interaction':
        return this.manager.worldRequest(request.method, request.params, request.request_id)
      case 'get_status': return this.manager.status()
      case 'get_snapshot': return this.manager.snapshot()
      case 'get_players': return this.manager.players()
      case 'connect': return this.manager.connect(request.params.port as number, request.params.permission as Permission | undefined, request.params.capabilities)
      case 'get_navigation_status': return this.manager.navigationStatus()
      case 'stop_movement': return this.manager.stopMovement(request.params)
      case 'move_to': case 'look_at': case 'follow_player':
        return this.manager.navigate(request.method, request.params, request.request_id)
      case 'disconnect': return this.manager.disconnect()
      case 'shutdown': return this.manager.shutdown()
      case 'send_chat':
        if (request.params.session_id !== this.manager.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
        return this.manager.sendChat(request.params.message)
    }
  }
  private respond(id: string | null, sessionId: string | null, result?: Json, error?: unknown): void {
    this.output.write({ schema_version: 1, kind: 'response', request_id: id,
      session_id: sessionId, timestamp: timestamp(), ok: error === undefined,
      ...(error === undefined ? { result: result ?? null } : { error: errorData(error) }) })
  }
  close(code = 0): Promise<void> {
    this.exitCode = Math.max(this.exitCode, code)
    if (this.finishPromise) return this.finishPromise
    this.closing = true
    this.input.pause()
    this.input.removeListener('data', this.onData)
    this.input.removeListener('end', this.onEnd)
    this.input.removeListener('error', this.onInputError)
    this.input.removeListener('close', this.onInputClose)
    this.signals?.removeListener('SIGINT', this.onSignal)
    this.signals?.removeListener('SIGTERM', this.onSignal)
    this.finishPromise = Promise.resolve().then(() => this.finish())
    return this.finishPromise
  }
  private async finish(): Promise<void> {
    try { await this.manager.shutdown() } catch { this.exitCode = 1 }
    await Promise.allSettled([...this.tasks])
    if (!(await this.output.flush())) this.exitCode = 1
    this.resolveDone(this.exitCode)
  }
}
