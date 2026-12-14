import { AdapterError, type Position } from './types.js'
import { ObjectRegistry } from './object-registry.js'
import { PermissionGuard } from './permission-guard.js'
import type { BlockView } from './world-types.js'
import { distance } from './stuck-detector.js'
export type ActionMethod = 'inspect_container' | 'interact_block'
export const interactable = new Set(['lever', 'stone_button', 'oak_button'])
export function aimPoint(block: BlockView): Position {
  const shape = block.shapes?.[0]
  return shape?.length === 6 ? { x: block.position.x + (shape[0]! + shape[3]!) / 2,
    y: block.position.y + (shape[1]! + shape[4]!) / 2, z: block.position.z + (shape[2]! + shape[5]!) / 2 }
    : { x: block.position.x + 0.5, y: block.position.y + 0.5, z: block.position.z + 0.5 }
}
export class InteractionPolicy {
  constructor(private readonly registry: ObjectRegistry, private readonly guard: PermissionGuard, private readonly inventoryKnown: () => boolean = () => true) {}
  check(method: ActionMethod, objectId: string): BlockView {
    const scanner = this.registry.scanner
    const block = this.registry.resolveBlock(objectId)
    this.guard.check(method === 'inspect_container' ? 'container.inspect' : 'world.interact', scanner.bot.game!.dimension!, block.position)
    if (method === 'inspect_container' ? block.name !== 'chest' : !interactable.has(block.name)) throw new AdapterError('UNSUPPORTED_BLOCK', 'Block is outside the verified action whitelist')
    const eye = scanner.eye(), aim = aimPoint(block)
    if (!eye || distance(eye, aim) > scanner.config.reach) throw new AdapterError('OUT_OF_RANGE', 'Target exceeds configured eye-to-target interaction reach')
    if (scanner.visibility(aim, block) !== 'VISIBLE') throw new AdapterError('OUT_OF_RANGE', 'A clear loaded line of sight to the target is required')
    if (!this.inventoryKnown()) throw new AdapterError('NOT_READY', 'Server inventory synchronization is required before activation')
    if (!scanner.bot.inventory || scanner.bot.heldItem || scanner.bot.inventory.slots[45]) throw new AdapterError('SAFETY_VIOLATION', 'Both hands must be empty; adapter will not equip or transfer items')
    if ((scanner.bot as unknown as { controlState?: { sneak?: boolean } }).controlState?.sneak) throw new AdapterError('SAFETY_VIOLATION', 'Sneaking activation is forbidden')
    return block
  }
}
