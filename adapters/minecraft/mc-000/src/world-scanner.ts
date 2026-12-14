import { Vec3 } from 'vec3'
import { performance } from 'node:perf_hooks'
import { AdapterError, type Json, type Position, position, timestamp } from './types.js'
import { coordinate, invalid, type WorldConfig } from './world-config.js'
import { type BlockView, type Visibility, type WorldPort, type WorldObject, samePosition } from './world-types.js'
import { distance } from './stuck-detector.js'
const air = new Set(['air', 'cave_air', 'void_air'])
export const isAir = (block: BlockView): boolean => air.has(block.name)
const vec = (p: Position): Vec3 => new Vec3(p.x, p.y, p.z)
export interface RayResult { kind: 'HIT' | 'CLEAR' | 'UNKNOWN'; block: BlockView | null; distance: number }
// Exact voxel traversal + shape intersection. Stops at the first unknown cell;
// unlike the upstream cursor helper, zero yaw and pitch are valid.
export function trace(bot: WorldPort, start: Position, direction: Position, range: number, targetPoint?: Position): RayResult {
  const origin = vec(start), dir = vec(direction).normalize(), cell = origin.floored()
  const steps = { x: Math.sign(dir.x), y: Math.sign(dir.y), z: Math.sign(dir.z) }
  const delta = { x: Math.abs(1 / dir.x), y: Math.abs(1 / dir.y), z: Math.abs(1 / dir.z) }
  const next = { x: Infinity, y: Infinity, z: Infinity }
  for (const k of ['x', 'y', 'z'] as const) if (steps[k]) next[k] = (cell[k] + (steps[k] > 0 ? 1 : 0) - origin[k]) / dir[k]
  let travelled = 0
  for (let n = 0; n < 256 && travelled <= range + 1e-8; n++) {
    const minY = bot.game?.minY, height = bot.game?.height
    if (typeof minY === 'number' && typeof height === 'number' && (cell.y < minY || cell.y >= minY + height)) return { kind: 'UNKNOWN', block: null, distance: travelled }
    const block = bot.blockAt?.(cell, false)
    if (!block) return { kind: 'UNKNOWN', block: null, distance: travelled }
    if (!isAir(block) && !block.shapes) return { kind: 'UNKNOWN', block: null, distance: travelled }
    if (!isAir(block) && block.shapes?.length === 0) {
      if (targetPoint && samePosition(cell, vec(targetPoint).floored())) return { kind: 'HIT', block, distance: distance(start, targetPoint) }
      return { kind: 'UNKNOWN', block: null, distance: travelled }
    }
    let hit = Infinity
    for (const shape of block.shapes ?? []) {
      if (shape.length !== 6 || !shape.every(Number.isFinite)) return { kind: 'UNKNOWN', block: null, distance: travelled }
      let near = 0, far = range
      for (const [i, k] of (['x', 'y', 'z'] as const).entries()) {
        const lo = cell[k] + shape[i]!, hi = cell[k] + shape[i + 3]!
        if (dir[k] === 0) { if (origin[k] < lo || origin[k] > hi) far = -1 }
        else { const a = (lo - origin[k]) / dir[k], b = (hi - origin[k]) / dir[k]; near = Math.max(near, Math.min(a, b)); far = Math.min(far, Math.max(a, b)) }
      }
      if (near <= far && near >= travelled - 1e-7) hit = Math.min(hit, near)
    }
    if (hit <= range) return { kind: 'HIT', block, distance: hit }
    const k = next.x <= next.y && next.x <= next.z ? 'x' : next.y <= next.z ? 'y' : 'z'
    travelled = next[k]; cell[k] += steps[k]; next[k] += delta[k]
  }
  return { kind: travelled > range ? 'CLEAR' : 'UNKNOWN', block: null, distance: Math.min(travelled, range) }
}
export class WorldScanner {
  private scanning = false
  private lastScan = -Infinity
  private epoch = 0
  constructor(readonly bot: WorldPort, readonly sessionId: string, readonly config: WorldConfig,
    private readonly ready: () => boolean, private readonly clock = () => performance.now()) {}
  assertReady(): void { if (!this.ready() || !position(this.bot.entity?.position) || !this.bot.game?.dimension || !this.bot.blockAt) throw new AdapterError('NOT_READY', 'World data requires a READY connection') }
  invalidate(): void { this.epoch++ }
  eye(): Position | null {
    const p = position(this.bot.entity?.position), h = (this.bot.entity as { eyeHeight?: number } | undefined)?.eyeHeight
    return p && typeof h === 'number' && Number.isFinite(h) && h > 0 && h <= 3 ? { x: p.x, y: p.y + h, z: p.z } : null
  }
  visibility(p: Position, block?: BlockView): Visibility {
    const eye = this.eye()
    if (!eye || distance(eye, p) > this.config.maxRadius) return 'UNKNOWN'
    const ray = trace(this.bot, eye, vec(p).minus(vec(eye)), distance(eye, p) + 1e-6, block ? p : undefined)
    if (ray.kind === 'UNKNOWN') return 'UNKNOWN'
    if (block) return ray.block && samePosition(ray.block.position, block.position) ? 'VISIBLE' : ray.kind === 'HIT' ? 'OCCLUDED' : 'UNKNOWN'
    return ray.kind === 'CLEAR' ? 'VISIBLE' : 'OCCLUDED'
  }
  private inWorld(p: Position): boolean {
    const { minY, height } = this.bot.game ?? {}
    return typeof minY !== 'number' || typeof height !== 'number' || (p.y >= minY && p.y < minY + height)
  }
  read(p: Position): BlockView | null {
    this.assertReady()
    if (!this.inWorld(p)) invalid('Coordinate lies outside the current dimension height')
    return this.bot.blockAt!(vec(p), false)
  }
  describe(block: BlockView): WorldObject {
    const center = vec(block.position).offset(0.5, 0.5, 0.5)
    return { object_id: null, type: 'BLOCK', session_id: this.sessionId, dimension: this.bot.game!.dimension!,
      position: { ...block.position }, distance: distance(this.bot.entity!.position!, center), name: block.name,
      state_id: block.stateId, properties: { ...block.getProperties() }, availability: isAir(block) ? 'AIR' : 'PRESENT',
      visibility_basis: 'LOADED_COLLISION_RAY_TO_TARGET_POINT',
      visibility: isAir(block) ? 'UNKNOWN' : this.visibility(center, block), observed_at: timestamp(), freshness: 'CLIENT_CACHE' }
  }
  get(p: Record<string, unknown>): WorldObject { const block = this.read(coordinate(p)); if (!block) throw new AdapterError('CHUNK_NOT_LOADED', 'Block is unknown: its chunk is not loaded'); return this.describe(block) }
  limit(p: Record<string, unknown>, key: string, max: number): number {
    const v = p[key] ?? max
    if (typeof v !== 'number' || !Number.isInteger(v) || v < 1 || v > max) invalid(`${key} must be 1..${max}`)
    return v
  }
  look(p: Record<string, unknown>): Json {
    this.assertReady(); const range = this.limit(p, 'max_distance', this.config.maxRadius), eye = this.eye(), e = this.bot.entity!
    if (!eye || !Number.isFinite(e.yaw) || !Number.isFinite(e.pitch)) return { availability: 'UNKNOWN', target: null }
    const yaw = e.yaw!, pitch = e.pitch!, ray = trace(this.bot, eye, { x: -Math.sin(yaw) * Math.cos(pitch), y: Math.sin(pitch), z: -Math.cos(yaw) * Math.cos(pitch) }, range)
    return { availability: ray.kind === 'HIT' ? 'PRESENT' : ray.kind === 'CLEAR' ? 'NO_TARGET_LOADED' : 'UNKNOWN',
      target: ray.block ? { ...this.describe(ray.block), visibility: 'VISIBLE' } : null }
  }
  async find(p: Record<string, unknown>): Promise<Json> {
    this.assertReady()
    const radius = this.limit(p, 'radius', this.config.maxRadius), count = this.limit(p, 'count', this.config.maxResults)
    if (typeof p.name !== 'string' || !this.bot.registry?.blocksByName[p.name]) invalid('Unknown block name in the 26.1 registry')
    if ((2 * radius + 1) ** 3 > this.config.maxCells) invalid('Search exceeds configured work budget')
    if (this.scanning) throw new AdapterError('BUSY', 'One world scan may run at a time')
    if (this.clock() - this.lastScan < this.config.scanIntervalMs) throw new AdapterError('RATE_LIMITED', 'World scans are rate limited')
    this.scanning = true; this.lastScan = this.clock()
    const epoch = this.epoch, dimension = this.bot.game!.dimension, origin = vec(this.bot.entity!.position!), base = origin.floored()
    const best: { block: BlockView; distance: number }[] = []
    const compare = (a: typeof best[number], b: typeof best[number]) => a.distance - b.distance || a.block.position.x - b.block.position.x || a.block.position.y - b.block.position.y || a.block.position.z - b.block.position.z
    let examined = 0, unknown = 0, matches = 0, work = 0, outside = 0
    try {
      for (let x = -radius; x <= radius; x++) for (let y = -radius; y <= radius; y++) for (let z = -radius; z <= radius; z++) {
        if (++work % this.config.batchCells === 0) {
          await new Promise<void>(resolve => setImmediate(resolve))
          this.assertReady()
          if (epoch !== this.epoch || this.bot.game?.dimension !== dimension) throw new AdapterError('WORLD_CHANGED', 'World changed during scan')
        }
        const pos = base.offset(x, y, z), d = distance(origin, pos.offset(0.5, 0.5, 0.5))
        if (d > radius) continue
        if (!this.inWorld(pos)) { outside++; continue }
        examined++
        const block = this.bot.blockAt!(pos, false)
        if (!block) { unknown++; continue }
        if (block.name !== p.name) continue
        matches++; best.push({ block, distance: d }); best.sort(compare); if (best.length > count) best.pop()
      }
      return { session_id: this.sessionId, dimension: dimension!, origin: { x: origin.x, y: origin.y, z: origin.z }, radius,
        results: best.map(v => ({ ...this.describe(v.block), distance: v.distance })), examined, unknown_cells: unknown, outside_world_cells: outside, matches, truncated: matches > count,
        coverage: unknown ? 'PARTIAL_UNKNOWN' : 'LOADED', consistency: 'INCREMENTAL_CLIENT_CACHE' }
    } finally { this.scanning = false }
  }
}
