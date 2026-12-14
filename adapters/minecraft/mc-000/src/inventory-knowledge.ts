import type { EventEmitter } from 'node:events'
import type { BotPort } from './types.js'
// Installed immediately after createBot, before READY. Allocated null slots are
// not proof that the server reported an empty inventory.
export class InventoryKnowledge {
  private known = false
  private readonly client?: EventEmitter
  constructor(private readonly bot: BotPort) {
    const client = bot._client as unknown as EventEmitter | undefined
    if (typeof client?.on === 'function') { this.client = client; client.on('window_items', this.items) }
    bot.on('respawn', this.reset); bot.on('death', this.reset)
  }
  private readonly items = (packet: { windowId?: number; items?: unknown[] }): void => {
    if (packet.windowId === 0 && Array.isArray(packet.items) && packet.items.length === 46) this.known = true
  }
  private readonly reset = (): void => { this.known = false }
  ready(): boolean { return this.known }
  close(): void { this.known = false; this.client?.removeListener('window_items', this.items); this.bot.removeListener('respawn', this.reset); this.bot.removeListener('death', this.reset) }
}
