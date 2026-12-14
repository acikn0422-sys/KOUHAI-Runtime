import { randomUUID } from 'node:crypto'
import { AdapterError, type Json } from './types.js'
import { type WorldPort, type WindowView, type BlockView } from './world-types.js'
import { OperationBoundary } from './operation-boundary.js'
import { itemData } from './inventory-inspector.js'
interface Pending { sent: boolean; processing: boolean; check: () => void; resolve: (data: Json) => void; reject: (error: unknown) => void; cleanup: () => void }
export class ContainerSession {
  private active?: Pending
  private quarantined = false
  private closed = false
  constructor(private readonly bot: WorldPort, private readonly boundary: OperationBoundary) {
    bot.on('windowOpen', this.onOpen)
  }
  available(): void {
    if (this.closed || this.quarantined) throw new AdapterError('NOT_READY', 'Container session requires reconnect after an uncertain open')
    if (this.active || this.bot.currentWindow) throw new AdapterError('BUSY', 'A container/window is already active')
    if (!this.bot.closeWindow || this.bot.supportFeature?.('stateIdUsed') !== true) throw new AdapterError('UNSUPPORTED_BLOCK', 'Read-only close requires the verified 26.1 state-ID window API')
  }
  async read(block: BlockView, timeoutMs: number, signal: AbortSignal, check: () => void, sent: () => void): Promise<Json> {
    this.available()
    if (block.name !== 'chest') throw new AdapterError('UNSUPPORTED_BLOCK', 'Only ordinary chest blocks are supported')
    check()
    return new Promise<Json>((resolve, reject) => {
      const abort = () => this.fail(pending, new AdapterError('CANCELLED', 'Container inspection cancelled'))
      const timer = setTimeout(() => this.fail(pending, new AdapterError('INTERACTION_TIMEOUT', 'Container did not provide a complete window before timeout')), timeoutMs)
      const pending: Pending = { sent: false, processing: false, check, resolve, reject,
        cleanup: () => { clearTimeout(timer); signal.removeEventListener('abort', abort) } }
      this.active = pending
      signal.addEventListener('abort', abort, { once: true })
      if (signal.aborted) { abort(); return }
      void this.boundary.activate(block, () => { if (this.active !== pending || signal.aborted) throw new AdapterError('CANCELLED', 'Container task is no longer active'); check() },
        () => { pending.sent = true; sent() }).catch(e => this.fail(pending, e))
    })
  }
  private readonly onOpen = (window: WindowView): void => {
    const p = this.active
    if (!p || !p.sent || p.processing) { this.quarantined = true; void this.closeWindow(window).catch(() => {}); return }
    p.processing = true
    void this.consume(p, window)
  }
  private async consume(p: Pending, window: WindowView): Promise<void> {
    try {
      p.check()
      if (!['minecraft:generic_9x3', 'minecraft:generic_9x6'].includes(window.type) ||
        ![27, 54].includes(window.inventoryStart) || window.slots.length !== window.inventoryStart + 36 ||
        window.inventoryEnd !== window.slots.length) throw new AdapterError('UNSUPPORTED_BLOCK', 'Unexpected chest window type or slot layout')
      const result: Json = { container_session_id: `container-${randomUUID()}`, window_id: window.id, window_type: window.type,
        slots: window.slots.slice(0, window.inventoryStart).map(itemData), slot_count: window.inventoryStart,
        read_only: true, closed: true, freshness: 'SERVER_WINDOW_ITEMS' }
      // windowOpen is emitted by 4.39.0 only after the initial slot packet is applied.
      await this.closeWindow(window)
      if (this.active !== p) return
      p.check(); this.active = undefined; p.cleanup(); p.resolve(result)
    } catch (error) { this.fail(p, error) }
  }
  private async closeWindow(window: WindowView): Promise<void> {
    if (this.closed || this.bot.currentWindow !== window) return
    try { await this.bot.closeWindow!(window) } catch {
      this.quarantined = true
      try { this.bot._client?.socket?.destroy() } catch { /* fail closed */ }
      throw new AdapterError('STATE_UNVERIFIED', 'Window close failed; transport closed')
    }
    if (this.bot.currentWindow === window) {
      this.quarantined = true
      try { this.bot._client?.socket?.destroy() } catch { /* fail closed */ }
      throw new AdapterError('STATE_UNVERIFIED', 'Window remained open after close')
    }
  }
  private fail(p: Pending, error: unknown): void {
    if (this.active !== p) return
    this.active = undefined; p.cleanup()
    if (p.sent) this.quarantined = true
    const window = this.bot.currentWindow
    if (window) void this.closeWindow(window).catch(() => {})
    p.reject(error)
  }
  close(): void {
    if (this.active) this.fail(this.active, new AdapterError('CONNECTION_LOST', 'Container session ended'))
    this.closed = true; this.bot.removeListener('windowOpen', this.onOpen)
  }
}
