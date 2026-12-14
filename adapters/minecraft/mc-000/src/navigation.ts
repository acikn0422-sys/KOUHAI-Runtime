import { TaskArbiter } from './task-arbiter.js'
import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { PathfinderDriver, type DriverFactory, type DriverNotice, type NavigationDriver } from './navigation-driver.js'
import { validateNavigation, type NavigationMethod, type NavigationParams } from './navigation-params.js'
import { distance, StuckDetector } from './stuck-detector.js'
import { AdapterError, type BotPort, type Emit, type EntityView, type ErrorCode, type Json,
  type Permission, type Position, position, timestamp } from './types.js'

type TaskState = 'ACCEPTED' | 'RUNNING' | 'SUCCEEDED' | 'FAILED' | 'CANCELLED' | 'TIMED_OUT'
interface Task {
  id: string; requestId: string; method: NavigationMethod; params: NavigationParams
  state: TaskState; phase: string; startedAt: string; endedAt: string | null; start: number
  origin: Position; dimension: string; target?: EntityView; targetId?: number; targetUuid?: string
  detector: StuckDetector; distance: number | null; error: { code: ErrorCode; message: string } | null
  timer?: ReturnType<typeof setInterval>; launch?: ReturnType<typeof setImmediate>
  resetWindow: number; resets: number
}

export class NavigationController {
  private active?: Task
  private last: Json = null
  private driver?: NavigationDriver
  private closed = false
  private stopFailed = false
  private readonly listeners: (() => void)[] = []
  constructor(private readonly bot: BotPort, readonly sessionId: string, readonly permission: Permission,
    private readonly emit: Emit, private readonly ready: () => boolean,
    private readonly createDriver: DriverFactory = bot => new PathfinderDriver(bot),
    private readonly clock = () => performance.now(), private readonly arbiter = new TaskArbiter()) {
    this.on('entityGone', (entity: EntityView) => {
      if (this.active?.target === entity || (this.active?.targetId !== undefined && this.active.targetId === entity.id)) {
        this.invalidate('TARGET_LOST', 'Follow target left tracking range or changed dimension')
      }
    })
    this.on('playerLeft', (player: { username?: string }) => {
      if (this.active?.params.player === player.username) this.invalidate('TARGET_LOST', 'Follow target disconnected')
    })
    this.on('game', () => {
      if (this.active && this.bot.game?.dimension !== this.active.dimension) this.invalidate('WORLD_CHANGED', 'Bot dimension changed')
    })
    this.on('respawn', () => this.invalidate('WORLD_CHANGED', 'Bot respawned'))
    this.on('death', () => this.invalidate('NOT_READY', 'Bot died'))
    // Runs before pathfinder physics: do not take one extra step after target loss,
    // dimension changes or the origin distance fence has been crossed.
    const tick = () => this.poll()
    bot.prependListener('physicsTick', tick)
    this.listeners.push(() => bot.removeListener('physicsTick', tick))
  }
  private on<T>(name: string, handler: (arg: T) => void): void {
    this.bot.on(name, handler); this.listeners.push(() => this.bot.removeListener(name, handler))
  }
  status(): Json {
    return { session_id: this.sessionId, permission: this.permission, ready: !this.closed && this.ready(),
      active_task: this.active ? this.view(this.active) : null, last_task: this.last === null ? null : structuredClone(this.last) }
  }
  private view(t: Task): Json {
    return { task_id: t.id, origin_request_id: t.requestId, session_id: this.sessionId, method: t.method,
      state: t.state, phase: t.phase, started_at: t.startedAt, ended_at: t.endedAt,
      target: t.params.target ? { ...t.params.target } : { player: t.params.player!, entity_id: t.targetId ?? null },
      origin: { ...t.origin }, dimension: t.dimension, radius: t.params.radius, max_distance: t.params.max_distance,
      timeout_ms: t.params.timeout_ms, distance: t.distance, error: t.error ? { ...t.error } : null }
  }
  start(method: NavigationMethod, raw: Record<string, unknown>, requestId: string): Json {
    if (this.permission !== 'Companion') throw new AdapterError('PERMISSION_DENIED', 'Movement requires Companion permission at connect')
    const params = validateNavigation(method, raw)
    if (params.session_id !== this.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
    if (this.closed || !this.ready()) throw new AdapterError('NOT_READY', 'Navigation requires READY state')
    if (this.active) throw new AdapterError('NAVIGATION_BUSY', 'Stop the active task before starting another')
    this.arbiter.available('navigation')
    const origin = position(this.bot.entity?.position)
    if (!origin || !this.bot.game?.dimension) throw new AdapterError('NOT_READY', 'Current position and dimension are required')
    const target = method === 'follow_player' ? this.findPlayer(params.player!) : undefined
    const targetPosition = params.target ?? position(target?.position)
    if (!targetPosition) throw new AdapterError('TARGET_LOST', 'Follow target has no valid tracked position')
    if (distance(origin, targetPosition) > params.max_distance) throw new AdapterError('DISTANCE_LIMIT', 'Target exceeds max_distance')
    try { this.driver ??= this.createDriver(this.bot) } catch {
      this.closed = true // A partial plugin injection must not be retried on this bot.
      throw new AdapterError('NAVIGATION_UNAVAILABLE', 'Navigation initialization failed; reconnect before retrying')
    }
    const now = this.clock()
    const task: Task = { id: `nav-${randomUUID()}`, requestId, method, params, state: 'ACCEPTED', phase: 'queued',
      startedAt: timestamp(), endedAt: null, start: now, origin, dimension: this.bot.game.dimension,
      target, targetId: target?.id, targetUuid: target?.uuid, detector: new StuckDetector(origin, now),
      distance: distance(origin, targetPosition), error: null, resetWindow: now, resets: 0 }
    this.arbiter.claim(task.id, 'navigation')
    this.active = task
    // Reserve the slot synchronously; launch after the IPC acceptance is written.
    task.launch = setImmediate(() => this.launch(task))
    return { accepted: true, arrived: false, task_id: task.id, state: 'ACCEPTED' }
  }
  private findPlayer(name: string): EntityView {
    if (name === this.bot.username) throw new AdapterError('INVALID_PARAMS', 'Cannot follow self')
    if (!this.bot.players?.[name]) throw new AdapterError('TARGET_LOST', 'Player is not online')
    const found = Object.values(this.bot.entities ?? {}).find(e => e.username === name && e.type === 'player' &&
      e.id !== this.bot.entity?.id && e.isValid !== false && position(e.position) !== null)
    if (!found || found.id === undefined) throw new AdapterError('TARGET_LOST', 'Player is online but not tracked in this dimension')
    return found
  }
  private launch(t: Task): void {
    if (this.active !== t || this.closed) return
    t.state = 'RUNNING'; t.phase = t.method === 'look_at' ? 'looking' : 'planning'
    this.emit('navigation_started', this.view(t), this.sessionId)
    if (!this.poll()) return
    t.timer = setInterval(() => { if (this.active === t) this.poll() }, 100)
    try {
      const notice = (event: DriverNotice) => { if (this.active === t && !this.closed) this.notice(t, event) }
      if (t.method === 'move_to') this.driver!.move(t.params.target!, t.params.radius, t.origin, t.params.max_distance, notice)
      else if (t.method === 'follow_player') this.driver!.follow(t.target!, t.params.radius, t.origin, t.params.max_distance, notice)
      else void this.driver!.look(t.params.target!).then(() => {
        if (this.active === t && this.poll()) this.finish(t, 'SUCCEEDED')
      }, () => this.finish(t, 'FAILED', 'NAVIGATION_FAILED', 'Look operation failed'))
    } catch { this.finish(t, 'FAILED', 'NAVIGATION_FAILED', 'Navigation driver failed to start') }
  }
  private notice(t: Task, event: DriverNotice): void {
    if (event.kind === 'error') this.finish(t, 'FAILED', event.code, 'Navigation operation failed or violated safety policy')
    else if (event.kind === 'reached') {
      // Dynamic follow NEVER terminates on goal_reached. Static success requires a
      // current pose check, not merely a library callback or a computed path.
      if (t.method === 'move_to' && this.poll()) this.finish(t, 'FAILED', 'GOAL_NOT_REACHED', 'Path ended outside the requested arrival radius')
    } else if (event.kind === 'path') {
      if (event.status === 'noPath') this.finish(t, 'FAILED', 'NO_PATH', 'No safe path in loaded terrain')
      else if (event.status === 'timeout') this.finish(t, 'TIMED_OUT', 'PATH_TIMEOUT', 'Path search exceeded its deadline')
      else t.phase = t.method === 'follow_player' ? 'following' : 'moving'
    } else if (event.kind === 'reset') {
      if (['goal_updated', 'movements_updated'].includes(event.reason)) return
      if (event.reason === 'stuck') { this.finish(t, 'FAILED', 'STUCK', 'Pathfinder detected a stuck bot'); return }
      if (['dig_error', 'place_error', 'no_scaffolding_blocks'].includes(event.reason)) {
        this.finish(t, 'FAILED', 'SAFETY_VIOLATION', 'Pathfinder attempted a forbidden operation'); return
      }
      const now = this.clock()
      if (now - t.resetWindow >= 10000) { t.resetWindow = now; t.resets = 0 }
      if (++t.resets > 20) this.finish(t, 'FAILED', 'REPLAN_LIMIT', 'Too many path resets in 10 seconds')
    }
  }
  // Public for deterministic tests; production polls by wall clock and before ticks.
  poll(): boolean {
    const t = this.active
    if (!t || this.closed) return false
    const fail = (code: ErrorCode, message: string) => { this.finish(t, 'FAILED', code, message); return false }
    if (!this.ready()) return fail('NOT_READY', 'Connection is no longer READY')
    if (this.bot.game?.dimension !== t.dimension) return fail('WORLD_CHANGED', 'Bot dimension changed')
    const pos = position(this.bot.entity?.position)
    if (!pos) return fail('NOT_READY', 'Bot position is invalid')
    if (t.target && (t.target.isValid === false || this.bot.entities?.[String(t.targetId)] !== t.target ||
      t.target.id !== t.targetId || t.target.uuid !== t.targetUuid || !this.bot.players?.[t.params.player!])) {
      return fail('TARGET_LOST', 'Follow target is no longer the same tracked online entity')
    }
    const target = t.params.target ?? position(t.target?.position)
    if (!target) return fail('TARGET_LOST', 'Target position is invalid')
    t.distance = distance(pos, target)
    if (distance(pos, t.origin) > t.params.max_distance || distance(target, t.origin) > t.params.max_distance || t.distance > t.params.max_distance) {
      return fail('DISTANCE_LIMIT', 'Bot or target exceeded the task distance fence')
    }
    const now = this.clock()
    if (t.params.timeout_ms && now - t.start >= t.params.timeout_ms) {
      this.finish(t, 'TIMED_OUT', 'NAVIGATION_TIMEOUT', 'Navigation task exceeded its deadline'); return false
    }
    if (t.state === 'ACCEPTED') return true
    if (t.method === 'look_at') return true
    const holding = t.distance <= t.params.radius
    if (t.method === 'move_to' && holding) { this.finish(t, 'SUCCEEDED'); return false }
    if (t.method === 'follow_player') t.phase = holding ? 'holding' : 'following'
    if (t.detector.sample(pos, target, holding, now)) return fail('STUCK', 'No movement for 8 seconds or no target progress for 20 seconds')
    return true
  }
  private finish(t: Task, state: TaskState, code?: ErrorCode, message = ''): void {
    if (this.active !== t) return
    this.active = undefined // Invalidate callbacks BEFORE touching plugin state.
    this.arbiter.release(t.id)
    clearImmediate(t.launch); clearInterval(t.timer)
    t.state = state; t.phase = 'finished'; t.endedAt = timestamp()
    t.error = code ? { code, message } : null
    try { this.driver?.stop() } catch {
      t.state = 'FAILED'; t.error = { code: 'NAVIGATION_FAILED', message: 'Stop failed; session must be disconnected' }
      // Fail closed. The caller cannot start another task on this controller.
      this.closed = true
      this.stopFailed = true
      try { this.bot._client?.socket?.destroy() } catch { /* transport already unavailable */ }
    }
    this.last = this.view(t)
    // Critical event bypasses perception throttling; the existing bounded output
    // still applies. On a broken output pipe no delivery guarantee is possible.
    this.emit('navigation_finished', structuredClone(this.last), this.sessionId)
  }
  stop(taskId?: string, emergency = false): Json {
    if (taskId && taskId !== this.active?.id) throw new AdapterError('CONFLICT', 'task_id is no longer active')
    const task = this.active
    if (task) this.finish(task, 'CANCELLED', 'CANCELLED', emergency ? 'Emergency stop requested' : 'Stop requested')
    else if (!this.closed) {
      try { this.driver?.stop() } catch {
        this.closed = true
        this.stopFailed = true
        try { this.bot._client?.socket?.destroy() } catch { /* already unavailable */ }
        throw new AdapterError('NAVIGATION_FAILED', 'Stop failed; transport was closed')
      }
    }
    if (this.stopFailed) throw new AdapterError('NAVIGATION_FAILED', 'Stop failed; transport was closed')
    return { stopped: true, task_id: task?.id ?? null, status: this.status() }
  }
  invalidate(code: ErrorCode, message: string): void {
    if (this.active) this.finish(this.active, 'FAILED', code, message)
  }
  close(code: ErrorCode = 'CONNECTION_LOST', message = 'Connection closed'): void {
    if (this.active) this.finish(this.active, code === 'CANCELLED' ? 'CANCELLED' : 'FAILED', code, message)
    this.closed = true
    try { this.driver?.close() } catch {
      try { this.bot._client?.socket?.destroy() } catch { /* already unavailable */ }
    } finally {
      for (const remove of this.listeners) remove()
      this.listeners.length = 0
    }
  }
}
