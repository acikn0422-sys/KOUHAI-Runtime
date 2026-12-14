import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { AdapterError, type Emit, type ErrorCode, type Json, errorData, timestamp } from './types.js'
import { type BlockView, blockKey, samePosition } from './world-types.js'
import { ObjectRegistry } from './object-registry.js'
import { InteractionPolicy, type ActionMethod } from './interaction-policy.js'
import { ContainerSession } from './container-session.js'
import { OperationBoundary } from './operation-boundary.js'
import { TaskArbiter } from './task-arbiter.js'
type State = 'PENDING' | 'INTERACTING' | 'VERIFYING' | 'COMPLETED' | 'FAILED' | 'CANCELLED'
interface Task {
  id: string; dimension: string; requestId: string; method: ActionMethod; objectId: string; block: BlockView; state: State; started: string
  ended: string | null; timeout: number; sent: boolean; result: Json; error: ReturnType<typeof errorData> | null
  controller: AbortController; launch?: ReturnType<typeof setImmediate>; timer?: ReturnType<typeof setTimeout>
}
export class InteractionController {
  private active?: Task
  private last: Json = null
  private closed = false
  private lastAction = -Infinity
  private readonly consumed = new Set<string>()
  private readonly uncertain = new Set<string>()
  constructor(private readonly registry: ObjectRegistry, private readonly policy: InteractionPolicy,
    private readonly containers: ContainerSession, private readonly boundary: OperationBoundary,
    private readonly arbiter: TaskArbiter, private readonly emit: Emit, private readonly clock = () => performance.now()) {}
  status(): Json { return { session_id: this.registry.scanner.sessionId, active_task: this.active ? this.view(this.active) : null, last_task: structuredClone(this.last) } }
  private view(t: Task): Json { return { task_id: t.id, origin_request_id: t.requestId, session_id: this.registry.scanner.sessionId,
    method: t.method, object_id: t.objectId, navigation_task_id: null, state: t.state, started_at: t.started, ended_at: t.ended,
    target: { name: t.block.name, position: { ...t.block.position }, dimension: t.dimension },
    action_sent: t.sent, verification: t.state === 'COMPLETED' ? 'VERIFIED' : t.sent ? 'UNVERIFIED' : 'NOT_ATTEMPTED',
    timeout_ms: t.timeout, result: structuredClone(t.result), error: t.error ? { ...t.error } : null } }
  start(method: ActionMethod, p: Record<string, unknown>, requestId: string): Json {
    if (p.session_id !== this.registry.scanner.sessionId) throw new AdapterError('CONFLICT', 'session_id is no longer current')
    if (this.closed) throw new AdapterError('NOT_READY', 'Interaction controller is closed')
    this.arbiter.available('interaction')
    const objectId = p.object_id as string, block = this.policy.check(method, objectId)
    if (this.consumed.has(objectId) || this.uncertain.has(blockKey(block.position))) throw new AdapterError('OBJECT_STALE', 'Target was already activated or has an unverified action; do not retry blindly')
    if (this.consumed.size >= 4096) throw new AdapterError('REQUEST_LIMIT', 'Action history limit reached; reconnect')
    const timeout = this.registry.scanner.limit(p, 'timeout_ms', this.registry.scanner.config.timeoutMs)
    if (this.clock() - this.lastAction < this.registry.scanner.config.actionIntervalMs) throw new AdapterError('RATE_LIMITED', 'World actions are rate limited')
    if (method === 'inspect_container') this.containers.available()
    else {
      const powered = block.getProperties().powered
      if (typeof powered !== 'boolean') throw new AdapterError('STATE_UNVERIFIED', 'Block powered state is unavailable')
      if (block.name !== 'lever' && powered) throw new AdapterError('CONFLICT', 'Button is already powered')
    }
    const t: Task = { id: `int-${randomUUID()}`, dimension: this.registry.scanner.bot.game!.dimension!, requestId, method, objectId, block, state: 'PENDING', started: timestamp(),
      ended: null, timeout, sent: false, result: null, error: null, controller: new AbortController() }
    this.arbiter.claim(t.id, 'interaction'); this.active = t; this.lastAction = this.clock()
    t.launch = setImmediate(() => { void this.run(t).catch(e => { if (this.active === t) this.finish(t, 'FAILED', errorData(e)) }) })
    return { accepted: true, completed: false, task_id: t.id, state: 'PENDING' }
  }
  private check(t: Task): BlockView {
    if (this.closed || this.active !== t || t.controller.signal.aborted) throw new AdapterError('CANCELLED', 'Interaction task is no longer active')
    return this.policy.check(t.method, t.objectId)
  }
  private phase(t: Task, state: State): void { if (this.active !== t) return; t.state = state; this.emit('interaction_progress', this.view(t), this.registry.scanner.sessionId) }
  private sent(t: Task): void {
    if (this.active !== t) return
    t.sent = true; this.consumed.add(t.objectId); this.phase(t, 'VERIFYING')
  }
  private async run(t: Task): Promise<void> {
    if (this.active !== t) return
    this.emit('interaction_started', this.view(t), this.registry.scanner.sessionId)
    t.timer = setTimeout(() => this.finish(t, 'FAILED', { code: t.sent && t.method === 'interact_block' ? 'STATE_UNVERIFIED' : 'INTERACTION_TIMEOUT', message: 'Interaction deadline reached; no automatic retry' }), t.timeout)
    const block = this.check(t)
    await this.boundary.look(block, () => { this.check(t) })
    this.check(t); this.phase(t, 'INTERACTING')
    if (t.method === 'inspect_container') {
      const result = await this.containers.read(block, t.timeout, t.controller.signal, () => { this.check(t) }, () => this.sent(t))
      if (this.active === t) { t.result = result; this.finish(t, 'COMPLETED') }
    } else await this.activateAndVerify(t, block)
  }
  private async activateAndVerify(t: Task, block: BlockView): Promise<void> {
    const bot = this.registry.scanner.bot, expected = block.name === 'lever' ? !block.getProperties().powered : true
    let observed: Json = null
    const observe = (_old: BlockView | null, next: BlockView | null) => {
      if (!t.sent || this.active !== t || !next || !samePosition(next.position, block.position)) return
      const properties = next.getProperties()
      if (bot.game?.dimension !== t.dimension || next.name !== block.name ||
        Object.entries(block.getProperties()).some(([key, value]) => key !== 'powered' && properties[key] !== value)) { this.finish(t, 'FAILED', { code: 'OBJECT_STALE', message: 'Target changed during verification' }); return }
      if (properties.powered === expected && next.stateId !== block.stateId) {
        observed = { before_state_id: block.stateId, after_state_id: next.stateId, powered: expected, source: 'SERVER_BLOCK_UPDATE' }
        t.result = observed; this.finish(t, 'COMPLETED')
      }
    }
    bot.on('blockUpdate', observe)
    const cleanup = () => bot.removeListener('blockUpdate', observe)
    t.controller.signal.addEventListener('abort', cleanup, { once: true })
    try {
      await this.boundary.activate(block, () => { this.check(t) }, () => this.sent(t))
      // API fulfillment alone does not complete the task. Listener remains until
      // a server block update or terminal timeout/cancellation aborts it.
    } catch (e) { cleanup(); throw e }
  }
  private finish(t: Task, state: State, error: ReturnType<typeof errorData> | null = null): void {
    if (this.active !== t) return
    this.active = undefined // invalidate old callbacks before cancellation cleanup
    t.state = state; t.error = error; t.ended = timestamp()
    if (state === 'COMPLETED' && t.method === 'inspect_container') this.consumed.delete(t.objectId)
    if (t.sent && state !== 'COMPLETED') this.uncertain.add(blockKey(t.block.position))
    clearImmediate(t.launch); clearTimeout(t.timer); t.controller.abort()
    this.arbiter.release(t.id)
    this.last = this.view(t); this.emit('interaction_finished', structuredClone(this.last), this.registry.scanner.sessionId)
  }
  stop(taskId?: string): Json {
    if (taskId && this.active?.id !== taskId) throw new AdapterError('CONFLICT', 'task_id is no longer active')
    const id = this.active?.id ?? null
    if (this.active) this.finish(this.active, 'CANCELLED', { code: 'CANCELLED', message: 'Interaction stopped' })
    return { stopped: true, task_id: id, status: this.status() }
  }
  invalidate(code: ErrorCode = 'WORLD_CHANGED', message = 'World observation invalidated'): void {
    if (this.active) this.finish(this.active, 'FAILED', { code, message })
  }
  close(code: ErrorCode = 'CONNECTION_LOST', message = 'Connection ended'): void {
    if (code === 'CANCELLED') this.stop(); else this.invalidate(code, message)
    this.closed = true
  }
}
