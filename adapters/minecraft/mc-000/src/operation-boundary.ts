import { AdapterError, type BotPort } from './types.js'
import { type BlockView, type WorldPort, samePosition } from './world-types.js'
const blocked = ['dig', 'placeBlock', '_placeBlockWithOptions', 'activateBlock', 'activateEntity', 'activateEntityAt',
  'activateItem', 'attack', 'equip', 'unequip', 'toss', 'tossStack', 'clickWindow', 'putAway', 'consume', 'fish',
  'openContainer', 'openChest', 'openFurnace', 'openDispenser', 'openEnchantingTable', 'openVillager', 'trade', 'craft',
  'writeBook', 'updateSign', 'openBlock', 'openEntity', 'transfer', '_genericPlace', '_syncWindow'] as const
interface Permit { block: BlockView; check: () => void; sent: () => void; used: boolean }
const boundaries = new WeakMap<BotPort, OperationBoundary>()
export function operationBoundary(bot: BotPort): OperationBoundary {
  let value = boundaries.get(bot)
  if (!value) { value = new OperationBoundary(bot as WorldPort); boundaries.set(bot, value) }
  return value
}
export class OperationBoundary {
  private readonly violations = new Set<() => void>()
  onViolation(fn: () => void): () => void { this.violations.add(fn); return () => this.violations.delete(fn) }
  private denied(message: string): never { for (const fn of this.violations) fn(); throw new AdapterError('PERMISSION_DENIED', message) }
  private permit?: Permit
  private readonly rawActivate?: (block: BlockView) => Promise<void>
  private readonly rawLook?: (yaw: number, pitch: number, force?: boolean) => Promise<void>
  private readonly fencedTransport: boolean
  private retired = false
  constructor(private readonly bot: WorldPort) {
    this.rawActivate = bot.activateBlock?.bind(bot); this.rawLook = bot.look?.bind(bot)
    const operations = bot as unknown as Record<string, unknown>
    const lookAt = operations.lookAt as ((point: unknown, force?: boolean) => Promise<void>) | undefined
    if (lookAt) operations.lookAt = (point: unknown, force?: boolean) => {
      const permit = this.permit
      if (permit) permit.check()
      // Activation's internal look must never leave an uncancellable smooth-look
      // waiter behind. The controller has already aimed with force=true.
      return lookAt.call(bot, point, permit ? true : force)
    }
    for (const name of blocked) operations[name] = () => { this.denied(`Operation forbidden: ${name}`) }
    const client = bot._client as unknown as { write?: (name: string, data: any) => void } | undefined
    this.fencedTransport = !!client?.write
    if (client?.write) {
      const write = client.write.bind(client)
      client.write = (name, data) => {
        if (['block_dig', 'use_item', 'use_entity', 'window_click', 'set_creative_slot'].includes(name)) this.denied(`Packet forbidden: ${name}`)
        if (name === 'block_place') {
          const permit = this.permit
          if (this.retired || !permit || permit.used || !data?.location || !samePosition(data.location, permit.block.position) || data.hand !== 0) this.denied('Block activation requires a single-use action permit')
          permit.check() // Final check AFTER Mineflayer's asynchronous look and BEFORE packet write.
          if (!this.bot.inventory || this.bot.heldItem || this.bot.inventory.slots[45]) throw new AdapterError('SAFETY_VIOLATION', 'Activation requires empty main hand and offhand')
          permit.used = true; permit.sent(); write(name, data); return
        }
        write(name, data)
      }
    }
  }
  async look(block: BlockView, check: () => void): Promise<void> {
    check()
    if (this.retired || !this.rawLook) throw new AdapterError('NOT_READY', 'Look capability unavailable')
    const p = this.bot.entity!.position!, height = (this.bot.entity as { eyeHeight?: number }).eyeHeight
    if (!height || !Number.isFinite(height)) throw new AdapterError('NOT_READY', 'Eye position unavailable')
    const dx = block.position.x + 0.5 - p.x, dy = block.position.y + 0.5 - p.y - height, dz = block.position.z + 0.5 - p.z
    await this.rawLook(Math.atan2(-dx, -dz), Math.atan2(dy, Math.hypot(dx, dz)), true)
    check()
  }
  async activate(block: BlockView, check: () => void, sent: () => void): Promise<void> {
    check()
    if (!['chest', 'lever', 'stone_button', 'oak_button'].includes(block.name)) throw new AdapterError('UNSUPPORTED_BLOCK', 'Operation boundary rejects this block')
    if (this.retired || !this.fencedTransport || !this.rawActivate || this.bot.version !== '26.1') throw new AdapterError('NOT_READY', 'Verified 26.1 operation boundary unavailable')
    if (this.permit) throw new AdapterError('BUSY', 'An activation is still in flight')
    const permit: Permit = { block, check, sent, used: false }; this.permit = permit
    try {
      await this.rawActivate(block)
      if (!permit.used) throw new AdapterError('STATE_UNVERIFIED', 'Mineflayer sent no permitted activation packet')
    } finally { if (this.permit === permit) this.permit = undefined }
  }
  retire(): void { this.retired = true; this.permit = undefined }
}
