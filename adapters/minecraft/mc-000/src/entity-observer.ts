import { type Json, position } from './types.js'
import { ObjectRegistry } from './object-registry.js'
import { distance } from './stuck-detector.js'
export class EntityObserver {
  constructor(private readonly registry: ObjectRegistry) {}
  async get(p: Record<string, unknown>): Promise<Json> {
    const scanner = this.registry.scanner
    scanner.assertReady()
    const radius = scanner.limit(p, 'radius', scanner.config.maxRadius), count = scanner.limit(p, 'count', scanner.config.maxResults)
    const origin = { ...scanner.bot.entity!.position! }, dimension = scanner.bot.game!.dimension
    // Entity table is already server-tracked. Bound processing, sorting and output.
    const candidates = []
    let examined = 0, truncated = false
    for (const key in scanner.bot.entities ?? {}) {
      if (examined >= scanner.config.maxEntities) { truncated = true; break }
      examined++
      const e = scanner.bot.entities![key]!, pos = position(e.position)
      if (e.id === scanner.bot.entity?.id || e.isValid === false || !pos || !Number.isSafeInteger(e.id)) continue
      const d = distance(origin, pos)
      if (d <= radius) candidates.push({ e, d })
    }
    candidates.sort((a, b) => a.d - b.d || a.e.id! - b.e.id!)
    return { session_id: scanner.sessionId, dimension: dimension!, results: candidates.slice(0, count).map(v => this.registry.entity(v.e)),
      examined, truncated: truncated || candidates.length > count, scope: 'SERVER_TRACKED_IN_CURRENT_DIMENSION' }
  }
}
