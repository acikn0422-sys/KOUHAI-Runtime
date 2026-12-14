import type { Position } from './types.js'

export const distance = (a: Position, b: Position): number => Math.hypot(a.x - b.x, a.y - b.y, a.z - b.z)
// Independent of physicsTick: a dead physics loop still times out. Holding a follow
// radius is healthy. A fixed target also has a bounded lack-of-progress deadline.
export class StuckDetector {
  private anchor: Position
  private movedAt: number
  private progressedAt: number
  private best = Infinity
  private target?: Position
  constructor(start: Position, now: number) {
    this.anchor = { ...start }; this.movedAt = now; this.progressedAt = now
  }
  sample(pos: Position, target: Position, holding: boolean, now: number): boolean {
    if (holding) {
      this.anchor = { ...pos }; this.movedAt = now; this.progressedAt = now; this.best = Infinity
      this.target = { ...target }; return false
    }
    if (distance(this.anchor, pos) >= 0.25) { this.anchor = { ...pos }; this.movedAt = now }
    if (!this.target || distance(this.target, target) >= 1) {
      this.target = { ...target }; this.best = Infinity; this.progressedAt = now
    }
    const remaining = distance(pos, target)
    if (remaining < this.best - 0.25) { this.best = remaining; this.progressedAt = now }
    return now - this.movedAt >= 8000 || now - this.progressedAt >= 20000
  }
}
