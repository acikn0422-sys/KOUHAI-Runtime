import { AdapterError, type Json } from './types.js'
import type { ItemView, WorldPort } from './world-types.js'
export function itemData(item: ItemView | null | undefined, slot: number): Json {
  if (item == null) return null
  if (typeof item.name !== 'string' || !Number.isSafeInteger(item.count) || item.count < 1 || !Number.isSafeInteger(item.type)) throw new AdapterError('STATE_UNVERIFIED', 'Invalid item data')
  // Deliberately bounded metadata projection; no cyclic/BigInt/NBT structures enter IPC.
  return { name: item.name, count: item.count, slot, type_id: item.type,
    metadata: Number.isSafeInteger(item.metadata) ? item.metadata! : null,
    stack_size: Number.isSafeInteger(item.stackSize) ? item.stackSize! : null,
    display_name: typeof item.displayName === 'string' ? item.displayName.slice(0, 256) : null }
}
export class InventoryInspector {
  constructor(private readonly bot: WorldPort, private readonly ready: () => boolean) {}
  get(): Json {
    if (!this.ready() || !this.bot.inventory) throw new AdapterError('NOT_READY', 'Inventory is unavailable')
    if (this.bot.currentWindow) throw new AdapterError('BUSY', 'Read inventory after the container window closes')
    if (this.bot.inventory.slots.length > 64) throw new AdapterError('STATE_UNVERIFIED', 'Unsupported inventory shape')
    return { slots: this.bot.inventory.slots.map(itemData), slot_count: this.bot.inventory.slots.length,
      freshness: 'CLIENT_CACHE', metadata_scope: 'name_count_type_metadata_stack_size_display_name' }
  }
}
