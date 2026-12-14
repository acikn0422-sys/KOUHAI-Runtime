import { AdapterError, type BotPort, type Emit, type ErrorCode, type Json } from './types.js'
import { WorldScanner } from './world-scanner.js'
import { ObjectRegistry } from './object-registry.js'
import { EntityObserver } from './entity-observer.js'
import { InventoryInspector } from './inventory-inspector.js'
import { ContainerSession } from './container-session.js'
import { InteractionPolicy } from './interaction-policy.js'
import { InteractionController } from './interaction.js'
import { PermissionGuard } from './permission-guard.js'
import { operationBoundary, type OperationBoundary } from './operation-boundary.js'
import { type Capability, type WorldConfig, coordinate } from './world-config.js'
import { validateWorld, type WorldMethod } from './world-params.js'
import type { WorldObject } from './world-types.js'
import { TaskArbiter } from './task-arbiter.js'
export class WorldUnderstanding {
  private readonly scanner: WorldScanner
  private readonly registry: ObjectRegistry
  private readonly entities: EntityObserver
  private readonly inventory: InventoryInspector
  private readonly containers: ContainerSession
  private readonly guard: PermissionGuard
  private readonly boundary: OperationBoundary
  readonly actions: InteractionController
  private readonly removers: (() => void)[] = []
  constructor(bot: BotPort, sessionId: string, config: WorldConfig, capabilities: Capability[], ready: () => boolean, emit: Emit, arbiter: TaskArbiter, inventoryKnown: () => boolean) {
    this.scanner = new WorldScanner(bot, sessionId, config, ready)
    this.registry = new ObjectRegistry(this.scanner); this.entities = new EntityObserver(this.registry)
    this.inventory = new InventoryInspector(bot, () => ready() && inventoryKnown()); this.guard = new PermissionGuard(capabilities, config, ready)
    this.boundary = operationBoundary(bot); this.containers = new ContainerSession(bot, this.boundary)
    this.actions = new InteractionController(this.registry, new InteractionPolicy(this.registry, this.guard, inventoryKnown), this.containers, this.boundary, arbiter, emit)
    const unload = () => this.actions.invalidate('CHUNK_NOT_LOADED', 'A chunk unloaded during the task')
    bot.on('chunkColumnUnload', unload); this.removers.push(() => bot.removeListener('chunkColumnUnload', unload))
  }
  async request(method: WorldMethod, p: Record<string, unknown>, requestId: string): Promise<Json> {
    validateWorld(method, p)
    switch (method) {
      case 'get_block': {
        const block = this.scanner.read(coordinate(p))
        if (!block) throw new AdapterError('CHUNK_NOT_LOADED', 'Block is unknown: its chunk is not loaded')
        return this.registry.block(block)
      }
      case 'find_blocks': {
        const result = await this.scanner.find(p) as Record<string, Json>
        const results: WorldObject[] = []; let changed = 0
        for (const value of result.results as WorldObject[]) {
          const current = this.scanner.read(value.position)
          if (!current || current.stateId !== value.state_id || current.name !== value.name) { changed++; continue }
          results.push({ ...this.registry.block(current), distance: value.distance })
        }
        return { ...result, results, changed_during_scan: changed }
      }
      case 'get_look_target': {
        const result = this.scanner.look(p) as Record<string, Json>, target = result.target as WorldObject | null
        if (target) { const block = this.scanner.read(target.position); if (block) result.target = { ...this.registry.block(block), visibility: 'VISIBLE' } }
        return result
      }
      case 'get_entities': return this.entities.get(p)
      case 'resolve_object': return this.registry.resolve(p.object_id as string)
      case 'get_inventory': return this.inventory.get()
      case 'inspect_container': case 'interact_block': return this.actions.start(method, p, requestId)
      case 'get_interaction_status': return this.actions.status()
      case 'stop_interaction': return this.actions.stop(p.task_id as string | undefined)
    }
  }
  invalidate(): void { this.actions.invalidate(); this.registry.invalidate() }
  close(code: ErrorCode, message: string): void {
    this.actions.close(code, message); this.guard.revoke(); this.containers.close(); this.boundary.retire(); this.registry.close()
    for (const remove of this.removers) remove(); this.removers.length = 0
  }
}
