import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { type Emit, type Json, timestamp } from './types.js'

export interface EventFrame {
  schema_version: 1
  kind: 'event'
  event_id: string
  event: string
  session_id: string | null
  timestamp: string
  data: Json
}
// Per-session normalizer: no tick forwarding and no unbounded event queue.
export class EventNormalizer {
  private readonly pending = new Map<string, Json>()
  private readonly last = new Map<string, number>()
  private windowStart: number
  private count = 0
  private dropped = 0
  private closed = false
  private readonly timer: ReturnType<typeof setInterval>
  constructor(private readonly sessionId: string, private readonly emit: Emit,
    private readonly clock = () => performance.now(), intervalMs = 100) {
    this.windowStart = clock()
    this.timer = setInterval(() => this.flush(), intervalMs)
  }
  publish(event: string, data: Json): void {
    if (this.closed) return
    if (event === 'position_changed' || event === 'health_changed') {
      this.pending.set(event, data)
      this.flush()
      return
    }
    this.deliver(event, data)
  }
  private rollWindow(): void {
    const now = this.clock()
    if (now - this.windowStart >= 1000) {
      this.windowStart = now
      this.count = 0
      if (this.dropped) {
        const count = this.dropped
        this.dropped = 0
        this.count++
        this.emit('events_dropped', { count, recovery: 'get_snapshot' }, this.sessionId)
      }
    }
  }
  private deliver(event: string, data: Json): void {
    this.rollWindow()
    if (this.count >= 20) { this.dropped++; return }
    this.count++
    this.emit(event, data, this.sessionId)
  }
  flush(): void {
    if (this.closed) return
    this.rollWindow()
    for (const [event, data] of this.pending) {
      const interval = event === 'position_changed' ? 1000 : 250
      const now = this.clock()
      if (now - (this.last.get(event) ?? -Infinity) < interval) continue
      this.last.set(event, now)
      this.pending.delete(event)
      this.deliver(event, data)
    }
  }
  clearPending(): void { this.pending.clear(); this.last.clear() }
  close(): void {
    this.closed = true
    clearInterval(this.timer)
    this.clearPending()
  }
}
export function eventFrame(event: string, data: Json, sessionId: string | null): EventFrame {
  return { schema_version: 1, kind: 'event', event_id: randomUUID(),
    event, session_id: sessionId, timestamp: timestamp(), data }
}
