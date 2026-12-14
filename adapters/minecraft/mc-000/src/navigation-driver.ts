import type { Bot } from 'mineflayer'
import { pathfinder, Movements, goals, type Move, type PartiallyComputedPath } from 'mineflayer-pathfinder'
import { Vec3 } from 'vec3'
import { AdapterError, type BotPort, type EntityView, type Position } from './types.js'
import { operationBoundary } from './operation-boundary.js'
import { distance } from './stuck-detector.js'

export type DriverNotice = { kind: 'path'; status: string } | { kind: 'reached' } |
  { kind: 'reset'; reason: string } | { kind: 'error'; code: 'SAFETY_VIOLATION' | 'NAVIGATION_FAILED' }
export interface NavigationDriver {
  move(target: Position, radius: number, origin: Position, limit: number, notify: (event: DriverNotice) => void): void
  follow(entity: EntityView, radius: number, origin: Position, limit: number, notify: (event: DriverNotice) => void): void
  look(target: Position): Promise<void>
  stop(): void
  close(): void
}
export type DriverFactory = (bot: BotPort) => NavigationDriver

// Public coordinates are continuous feet coordinates. Pathfinder evaluates integer
// lattice nodes; only the controller's measured continuous distance proves arrival.
export class FeetGoal extends goals.Goal {
  private readonly planningRadius: number
  constructor(readonly target: Position, readonly radius: number) {
    super()
    // Upstream considers a node reached at <=0.35 on each horizontal axis.
    // Reserve 0.5 blocks inside the requested radius, retaining the nearest lattice
    // point for fractional coordinates. The live-distance check is still final.
    const nearest = { x: Math.floor(target.x) + 0.5, y: Math.round(target.y), z: Math.floor(target.z) + 0.5 }
    this.planningRadius = Math.max(radius - 0.5, distance(nearest, target))
  }
  heuristic(node: Move): number { return Math.max(0, distance(this.center(node), this.target) - this.planningRadius) }
  isEnd(node: Move): boolean { return distance(this.center(node), this.target) <= this.planningRadius + 1e-9 }
  // Upstream post-processing mutates partial A* nodes to block centres. Flooring
  // makes this idempotent across both raw and already-processed search nodes.
  private center(node: Position): Position { return { x: Math.floor(node.x) + 0.5, y: node.y, z: Math.floor(node.z) + 0.5 } }
}

export function safeMovements(bot: Bot, origin: Position, limit: number): Movements {
  const movements = new Movements(bot)
  movements.canDig = false
  movements.canOpenDoors = false
  movements.allow1by1towers = false
  movements.allowParkour = false
  movements.allowSprinting = false
  movements.allowFreeMotion = false
  movements.scafoldingBlocks = []
  movements.openable.clear()
  movements.maxDropDown = 1
  movements.infiniteLiquidDropdownDistance = false
  movements.exclusionAreasBreak = [() => 100]
  movements.exclusionAreasPlace = [() => 100]
  // Avoid fluids, damage, portals and pressure plates. This is a movement policy,
  // not a promise of a side-effect-free server (e.g. passive pickup/trampling).
  for (const block of bot.registry.blocksArray) {
    if (/water|lava|fire|cactus|magma|campfire|berry_bush|powder_snow|portal|pressure_plate/.test(block.name)) {
      movements.blocksToAvoid.add(block.id)
    }
  }
  movements.exclusionAreasStep = [block => {
    if (!block.position || distance({ x: block.position.x + 0.5, y: block.position.y, z: block.position.z + 0.5 }, origin) > limit) return 100
    const support = bot.blockAt(block.position.offset(0, -1, 0), false)
    return movements.blocksToAvoid.has(block.type) || (support && movements.blocksToAvoid.has(support.type)) ? 100 : 0
  }]
  return movements
}

export class PathfinderDriver implements NavigationDriver {
  private readonly bot: Bot
  private readonly listeners: (() => void)[] = []
  private notify?: (event: DriverNotice) => void
  private goal?: goals.Goal
  private armed = false
  private closed = false
  private inPlugin = 0
  private needsReset = false
  private readonly originalLook: Bot['look']
  constructor(private readonly port: BotPort) {
    const bot = this.bot = port as unknown as Bot
    if (bot.version !== '26.1' || !bot.registry || !bot.physics || !bot.setControlState || !bot.lookAt) {
      throw new AdapterError('NAVIGATION_UNAVAILABLE', 'Navigation requires initialized Minecraft 26.1 plugins')
    }
    this.originalLook = bot.look.bind(bot)
    const controls = bot.setControlState.bind(bot)
    bot.setControlState = (control, state) => {
      if (state && (!this.armed || this.closed || control === 'sprint')) return
      controls(control, state)
    }
    bot.look = (yaw, pitch, force) => this.armed && !this.closed
      ? this.originalLook(yaw, pitch, force) : Promise.resolve()
    // Install at the actual operation boundary. Throw before any original operation
    // or packet write. Never restore dangerous operations on a retired session.
    this.listeners.push(operationBoundary(port).onViolation(() => this.notify?.({ kind: 'error', code: 'SAFETY_VIOLATION' })))
    const pluginEvents = ['physicsTick', 'blockUpdate', 'chunkColumnLoad'] as const
    const before = new Map(pluginEvents.map(name => [name, port.listeners(name)]))
    try {
      // Direct injection is the documented plugin function, once per ready session.
      pathfinder(bot)
      bot.pathfinder.thinkTimeout = 1500
      bot.pathfinder.tickTimeout = 20
      for (const name of pluginEvents) {
        const added = port.listeners(name).filter(listener => !before.get(name)!.includes(listener))
        for (const listener of added) {
          port.removeListener(name, listener)
          const guarded = (...args: unknown[]) => {
            if (!this.armed || this.closed) return
            this.inPlugin++
            try { listener.apply(bot, args) } catch {
              this.notify?.({ kind: 'error', code: 'NAVIGATION_FAILED' })
              this.stop()
            } finally {
              this.inPlugin--
              if (!this.inPlugin && this.needsReset) this.reset()
            }
          }
          port.on(name, guarded)
          this.listeners.push(() => port.removeListener(name, guarded))
        }
      }
      this.on('path_update', (path: PartiallyComputedPath) => {
        if (path.path.some(node => node.toBreak.length || node.toPlace.length || node.parkour)) {
          this.notify?.({ kind: 'error', code: 'SAFETY_VIOLATION' }); this.stop(); return
        }
        this.notify?.({ kind: 'path', status: path.status })
      })
      this.on('path_reset', (reason: string) => this.notify?.({ kind: 'reset', reason }))
      this.on('goal_reached', (goal: goals.Goal) => {
        if (goal === this.goal) this.notify?.({ kind: 'reached' })
      })
    } catch {
      // Remove partially injected listeners; preserve the operation fence.
      for (const name of pluginEvents) for (const listener of port.listeners(name)) {
        if (!before.get(name)!.includes(listener)) port.removeListener(name, listener)
      }
      for (const remove of this.listeners) remove()
      this.closed = true
      throw new AdapterError('NAVIGATION_UNAVAILABLE', 'Pathfinder initialization failed for 26.1')
    }
  }
  private on<T>(name: string, fn: (value: T) => void): void {
    const listener = (value: T) => { if (this.armed && !this.closed) fn(value) }
    this.port.on(name, listener)
    this.listeners.push(() => this.port.removeListener(name, listener))
  }
  private start(goal: goals.Goal, dynamic: boolean, origin: Position, limit: number, notify: (e: DriverNotice) => void): void {
    if (this.closed) throw new AdapterError('NAVIGATION_UNAVAILABLE', 'Navigation driver is closed')
    this.stop()
    this.bot.pathfinder.setMovements(safeMovements(this.bot, origin, limit))
    this.goal = goal; this.notify = notify; this.armed = true
    this.bot.pathfinder.setGoal(goal, dynamic)
  }
  move(target: Position, radius: number, origin: Position, limit: number, notify: (e: DriverNotice) => void): void {
    this.start(new FeetGoal(target, radius), false, origin, limit, notify)
  }
  follow(entity: EntityView, radius: number, origin: Position, limit: number, notify: (e: DriverNotice) => void): void {
    // GoalFollow does not emit goal_reached for dynamic goals. Entity validity is
    // checked independently by NavigationController, including identity replacement.
    this.start(new goals.GoalFollow(entity as unknown as
      ConstructorParameters<typeof goals.GoalFollow>[0], radius), true, origin, limit, notify)
  }
  async look(target: Position): Promise<void> {
    if (this.closed) throw new AdapterError('NAVIGATION_UNAVAILABLE', 'Navigation driver is closed')
    this.armed = true
    await this.bot.lookAt(new Vec3(target.x, target.y, target.z), true)
  }
  stop(): void {
    this.armed = false; this.notify = undefined; this.goal = undefined
    this.bot.clearControlStates()
    // A path_update listener can cancel inside upstream's tick, BEFORE it assigns
    // the computed path. Fence inputs now and discard that path after the tick.
    this.needsReset = true
    if (!this.inPlugin) this.reset()
  }
  private reset(): void {
    this.needsReset = false
    this.bot.pathfinder.setGoal(null)
    this.bot.clearControlStates()
    const { yaw, pitch } = this.bot.entity
    if (Number.isFinite(yaw) && Number.isFinite(pitch)) void this.originalLook(yaw, pitch, true).catch(() => {})
  }
  close(): void {
    if (this.closed) return
    this.stop(); this.closed = true
    for (const remove of this.listeners) remove()
    this.listeners.length = 0
  }
}
