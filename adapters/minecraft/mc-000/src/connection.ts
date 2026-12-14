import { InventoryKnowledge } from './inventory-knowledge.js'
import { WorldUnderstanding } from './world.js'
import { worldConfig, type WorldConfig, type Capability } from './world-config.js'
import { validateCapabilities } from './permission-guard.js'
import type { WorldMethod } from './world-params.js'
import { TaskArbiter } from './task-arbiter.js'
import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import type { BotOptions } from 'mineflayer'
import { EventNormalizer } from './events.js'
import { SnapshotBuilder, emptyPlayers, emptySnapshot } from './perception.js'
import { NavigationController } from './navigation.js'
import type { DriverFactory } from './navigation-driver.js'
import type { NavigationMethod } from './navigation-params.js'
import { AdapterError, type BotFactory, type BotPort, type Emit, type Json,
  type State, type Permission, errorData, timestamp } from './types.js'

const transitions: Record<State, readonly State[]> = {
  DISCONNECTED: ['CONNECTING'], CONNECTING: ['SPAWNED', 'STOPPING', 'FAILED'],
  SPAWNED: ['READY', 'STOPPING', 'FAILED'], READY: ['SPAWNED', 'STOPPING', 'FAILED'],
  STOPPING: ['DISCONNECTED', 'FAILED'], FAILED: ['CONNECTING', 'DISCONNECTED']
}
export function assertTransition(from: State, to: State): void {
  if (!transitions[from].includes(to)) throw new Error(`Illegal transition: ${from} -> ${to}`)
}
export function connectionOptions(port: number): BotOptions {
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new AdapterError('INVALID_PARAMS', 'port must be an integer in 1..65535')
  }
  return { host: '127.0.0.1', port, username: 'Kouhai', auth: 'offline', version: '26.1',
    hideErrors: true, logErrors: false, respawn: false }
}
function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no })
  // Events can invalidate a session before the caller attaches a rejection handler.
  void promise.catch(() => {})
  return { promise, resolve, reject }
}
interface Session {
  id: string
  port: number
  permission: Permission
  inventory?: InventoryKnowledge
  capabilities: Capability[]
  arbiter: TaskArbiter
  world?: WorldUnderstanding
  navigation?: NavigationController
  bot?: BotPort
  observer?: SnapshotBuilder
  events: EventNormalizer
  listeners: (() => void)[]
  connected: ReturnType<typeof deferred<Json>>
  stopped: ReturnType<typeof deferred<Json>>
  connectTimer?: ReturnType<typeof setTimeout>
  stopTimer?: ReturnType<typeof setTimeout>
  spawned: boolean
  initialReady: boolean
  stopping: boolean
  failure?: AdapterError
}
export class ConnectionManager {
  private currentState: State = 'DISCONNECTED'
  private session?: Session
  private lastSessionId: string | null = null
  private lastError: ReturnType<typeof errorData> | null = null
  private changedAt = timestamp()
  private closing = false
  private shutdownPromise?: Promise<Json>
  private lastChat = -Infinity
  constructor(private readonly createBot: BotFactory, private readonly emit: Emit = () => {},
    private readonly settings = { connectTimeoutMs: 30000, stopTimeoutMs: 3000 },
    private readonly clock = () => performance.now(), private readonly driverFactory?: DriverFactory, private readonly worldSettings: WorldConfig = worldConfig()) {}
  get state(): State { return this.currentState }
  get sessionId(): string | null { return this.session?.id ?? null }
  get shuttingDown(): boolean { return this.closing }
  status(): Json {
    return { state: this.state, session_id: this.sessionId, last_session_id: this.lastSessionId,
      capabilities: this.session?.capabilities ? [...this.session.capabilities] : [],
      changed_at: this.changedAt, permission: this.session?.permission ?? 'Observer', version: '26.1',
      host: '127.0.0.1', port: this.session?.port ?? null, username: 'Kouhai',
      shutting_down: this.closing, last_error: this.lastError }
  }
  private transition(next: State, sessionId = this.sessionId): void {
    assertTransition(this.state, next)
    const previous = this.state
    this.currentState = next
    this.changedAt = timestamp()
    this.emit('connection_state', { previous, ...this.status() as Record<string, Json> }, sessionId)
  }
  connect(port: number, permission: Permission = 'Observer', requestedCapabilities: unknown = []): Promise<Json> {
    const options = connectionOptions(port)
    const capabilities = validateCapabilities(permission, requestedCapabilities, this.worldSettings)
    if (permission !== 'Observer' && permission !== 'Companion') throw new AdapterError('INVALID_PARAMS', 'Unknown permission')
    if (this.closing) throw new AdapterError('SHUTTING_DOWN', 'Adapter is shutting down')
    if (this.session) {
      if (this.session.stopping) throw new AdapterError('BUSY', 'Wait for disconnect to finish')
      if (this.session.port !== port) throw new AdapterError('CONFLICT', 'Disconnect before changing the port')
      if (JSON.stringify(this.session.capabilities) !== JSON.stringify(capabilities)) throw new AdapterError('CONFLICT', 'Disconnect before changing capabilities')
      if (this.session.permission !== permission) throw new AdapterError('CONFLICT', 'Disconnect before changing permission')
      if (this.state === 'READY') return Promise.resolve(this.status())
      if (this.session.initialReady) throw new AdapterError('BUSY', 'Waiting for world state to become ready')
      return this.session.connected.promise
    }
    const id = randomUUID()
    const s: Session = { id, port, permission, capabilities, arbiter: new TaskArbiter(), listeners: [], connected: deferred<Json>(), stopped: deferred<Json>(),
      events: new EventNormalizer(id, this.emit), spawned: false, initialReady: false, stopping: false }
    this.session = s
    this.lastError = null
    this.transition('CONNECTING')
    s.connectTimer = setTimeout(() => this.fail(s,
      new AdapterError('CONNECT_TIMEOUT', 'No READY state within the connection deadline')), this.settings.connectTimeoutMs)
    try {
      s.bot = this.createBot(options)
      s.inventory = new InventoryKnowledge(s.bot)
      this.on(s, 'spawn', () => {
        s.spawned = true
        if (this.state === 'CONNECTING') this.transition('SPAWNED')
        this.tryReady(s)
      })
      this.on(s, 'end', () => {
        if (!s.stopping) s.failure = new AdapterError('CONNECTION_LOST', 'Server connection ended unexpectedly')
        this.finish(s)
      }, true)
      this.on(s, 'error', (error: Error) => this.fail(s,
        new AdapterError('CONNECT_FAILED', `Minecraft connection failed: ${String(error?.message ?? 'unknown').slice(0, 512)}`)), true)
      this.on(s, 'kicked', (reason: unknown) => this.fail(s,
        new AdapterError('KICKED', `Server kicked the bot: ${typeof reason === 'string' ? reason.slice(0, 512) : 'see server log'}`)), true)
      s.observer = new SnapshotBuilder(s.bot, id, s.events, () => this.tryReady(s), requiresSpawn => {
        s.world?.invalidate()
        s.navigation?.invalidate('WORLD_CHANGED', 'World readiness was invalidated')
        if (requiresSpawn) s.spawned = false
        if (this.state === 'READY') this.transition('SPAWNED')
      })
    } catch {
      s.failure = new AdapterError('CONNECT_FAILED', 'Unable to initialize Minecraft connection')
      if (s.bot) this.stopSession(s)
      else this.finish(s)
    }
    return s.connected.promise
  }
  private on<T extends unknown[]>(s: Session, name: string, handler: (...args: T) => void, duringStop = false): void {
    const guarded = (...args: T) => {
      if (this.session === s && (!s.stopping || duringStop)) handler(...args)
    }
    s.bot!.on(name, guarded)
    s.listeners.push(() => s.bot!.removeListener(name, guarded))
  }
  private tryReady(s: Session): void {
    if (this.session !== s || s.stopping || !s.spawned || !s.observer?.world.ready()) return
    if (this.state !== 'SPAWNED') return
    clearTimeout(s.connectTimer)
    s.initialReady = true
    s.world ??= new WorldUnderstanding(s.bot!, s.id, this.worldSettings, s.capabilities,
      () => this.session === s && !s.stopping && this.state === 'READY', this.emit, s.arbiter, () => s.inventory?.ready() === true)
    s.navigation ??= new NavigationController(s.bot!, s.id, s.permission, this.emit,
      () => this.session === s && !s.stopping && this.state === 'READY', this.driverFactory, this.clock, s.arbiter)
    this.transition('READY')
    s.connected.resolve(this.status())
  }
  private fail(s: Session, error: AdapterError): void {
    if (this.session !== s) return
    s.failure ??= error
    this.stopSession(s)
  }
  private stopSession(s: Session): Promise<Json> {
    if (s.stopping) return s.stopped.promise
    s.stopping = true
    clearTimeout(s.connectTimer)
    s.inventory?.close()
    s.world?.close(s.failure?.code ?? 'CANCELLED', s.failure?.message ?? 'Connection ended')
    s.navigation?.close(s.failure?.code ?? 'CANCELLED', s.failure?.message ?? 'Connection stopping')
    s.observer?.close()
    s.observer = undefined
    s.events.close()
    s.connected.reject(s.failure ?? new AdapterError('CANCELLED', 'Connection cancelled'))
    this.transition('STOPPING')
    s.stopTimer = setTimeout(() => {
      if (this.session !== s) return
      s.failure ??= new AdapterError('DISCONNECT_TIMEOUT', 'Graceful disconnect timed out; transport destroyed')
      this.destroy(s)
      this.finish(s)
    }, this.settings.stopTimeoutMs)
    try {
      if (s.bot?.quit) s.bot.quit('MC-001 disconnect')
      else if (s.bot) s.bot.end('MC-001 disconnect')
      else this.finish(s)
    } catch {
      s.failure ??= new AdapterError('CONNECT_FAILED', 'Disconnect transport failed')
      this.destroy(s)
      this.finish(s)
    }
    return s.stopped.promise
  }
  private destroy(s: Session): void {
    try { s.bot?._client?.socket?.destroy() } catch { /* still release adapter-owned resources */ }
  }
  private finish(s: Session): void {
    if (this.session !== s) return
    clearTimeout(s.connectTimer)
    clearTimeout(s.stopTimer)
    s.inventory?.close()
    s.world?.close(s.failure?.code ?? 'CANCELLED', s.failure?.message ?? 'Connection ended')
    s.navigation?.close(s.failure?.code ?? 'CANCELLED', s.failure?.message ?? 'Connection ended')
    s.observer?.close()
    s.events.close()
    if (s.bot) {
      // A retired transport may report a late error. No closure retains this manager.
      s.bot.on('error', ignoreLateError)
      for (const remove of s.listeners) remove()
    }
    s.listeners.length = 0
    this.destroy(s)
    this.lastSessionId = s.id
    this.lastError = s.failure ? errorData(s.failure) : this.lastError
    this.session = undefined
    this.transition(s.failure ? 'FAILED' : 'DISCONNECTED', s.id)
    s.connected.reject(s.failure ?? new AdapterError('CANCELLED', 'Connection cancelled'))
    if (s.failure) s.stopped.reject(s.failure)
    else s.stopped.resolve(this.status())
  }
  disconnect(): Promise<Json> {
    if (this.session) return this.stopSession(this.session)
    if (this.state === 'FAILED') this.transition('DISCONNECTED')
    return Promise.resolve(this.status())
  }
  shutdown(): Promise<Json> {
    if (!this.shutdownPromise) {
      this.closing = true
      const done = deferred<Json>()
      this.shutdownPromise = done.promise
      try { void this.disconnect().then(done.resolve, done.reject) } catch (error) { done.reject(error) }
    }
    return this.shutdownPromise
  }
  snapshot(): Json {
    return { state: this.state, ...((this.session?.observer?.snapshot() ??
      emptySnapshot(this.sessionId)) as Record<string, Json>) }
  }
  players(): Json { return this.session?.observer?.players() ?? emptyPlayers(this.sessionId) }
  navigationStatus(): Json {
    return this.session?.navigation?.status() ?? { session_id: this.sessionId, ready: false,
      permission: this.session?.permission ?? 'Observer', active_task: null, last_task: null }
  }
  navigate(method: NavigationMethod, params: Record<string, unknown>, requestId: string): Json {
    if ((this.session?.permission ?? 'Observer') !== 'Companion') throw new AdapterError('PERMISSION_DENIED', 'Movement requires Companion permission')
    if (params.session_id !== this.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
    if (this.closing || this.state !== 'READY' || !this.session?.navigation) throw new AdapterError('NOT_READY', 'Navigation requires READY state')
    return this.session.navigation.start(method, params, requestId)
  }
  stopMovement(params: Record<string, unknown>): Json {
    if (params.session_id !== undefined && params.session_id !== this.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
    if (params.emergency === true) {
      const interaction = this.session?.world?.actions.stop() ?? { stopped: true, task_id: null }
      const navigation = this.session?.navigation?.stop(undefined, true) ?? { stopped: true, task_id: null }
      return { stopped: true, interaction, navigation }
    }
    if (!this.session?.navigation) {
      if (params.task_id) throw new AdapterError('CONFLICT', 'task_id is no longer active')
      return { stopped: true, task_id: null, status: this.navigationStatus() }
    }
    return this.session.navigation.stop(params.task_id as string | undefined, params.emergency === true)
  }
  worldRequest(method: WorldMethod, params: Record<string, unknown>, requestId: string): Json | Promise<Json> {
    if (params.session_id !== undefined && params.session_id !== this.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
    if (method === 'get_interaction_status') return this.session?.world?.actions.status() ?? { session_id: this.sessionId, active_task: null, last_task: null }
    if (method === 'stop_interaction') {
      if (params.emergency === true) return this.stopMovement({ emergency: true })
      if (!this.session?.world) {
        if (params.task_id) throw new AdapterError('CONFLICT', 'task_id is no longer active')
        return { stopped: true, task_id: null }
      }
      return this.session.world.actions.stop(params.task_id as string | undefined)
    }
    if (this.closing || this.state !== 'READY' || !this.session?.world) throw new AdapterError('NOT_READY', 'World methods require READY state')
    return this.session.world.request(method, params, requestId)
  }
  sendChat(message: unknown): Json {
    validateChat(message)
    if (this.closing) throw new AdapterError('SHUTTING_DOWN', 'Adapter is shutting down')
    if (this.state !== 'READY' || !this.session?.bot?.chat) {
      throw new AdapterError('NOT_READY', 'Chat requires READY state')
    }
    if (this.clock() - this.lastChat < 2000) throw new AdapterError('RATE_LIMITED', 'Chat limit: one message per 2000 ms')
    this.lastChat = this.clock()
    try { this.session.bot.chat(message) } catch {
      throw new AdapterError('CHAT_FAILED', 'Mineflayer did not accept the message')
    }
    return { accepted: true, delivery_confirmed: false }
  }
}
function ignoreLateError(): void {}
export function validateChat(message: unknown): asserts message is string {
  if (typeof message !== 'string' || message.length < 1 || message.length > 256 ||
    message.trim().length === 0 || /[\u0000-\u001f\u007f-\u009f\u2028\u2029\u00a7]/u.test(message) ||
    /[\uD800-\uDFFF]/u.test(message)) {
    throw new AdapterError('INVALID_PARAMS', 'message must be 1..256 UTF-16 units of single-line, well-formed text')
  }
  if (message.trimStart().startsWith('/')) throw new AdapterError('PERMISSION_DENIED', 'Server commands are forbidden')
}
