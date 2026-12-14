import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'
import { AdapterError, type EntityView, type Position, position, timestamp } from './types.js'
import { type WorldObject, type ObjectType, type BlockView, blockKey, samePosition } from './world-types.js'
import { WorldScanner, isAir } from './world-scanner.js'
import { distance } from './stuck-detector.js'
interface Entry { id: string; key: string; dimension: string; created: number; type: ObjectType; pos: Position;
  stateId?: number; name: string; entity?: EntityView; entityId?: number; uuid?: string }
export function classify(e: EntityView): ObjectType {
  if (e.type === 'player') return 'PLAYER'
  if (e.name === 'item') return 'DROPPED_ITEM'
  if (e.type === 'mob' || ['animal', 'hostile', 'passive', 'water_creature', 'ambient'].includes(e.type ?? '')) return 'MOB'
  return 'OTHER_ENTITY'
}
export class ObjectRegistry {
  private readonly entries = new Map<string, Entry>()
  private readonly keys = new Map<string, string>()
  private readonly listeners: (() => void)[] = []
  private dimension?: string
  private closed = false
  constructor(readonly scanner: WorldScanner, private readonly clock = () => performance.now()) {
    this.dimension = scanner.bot.game?.dimension
    this.on('blockUpdate', (old: BlockView | null, next: BlockView | null) => {
      const pos = next?.position ?? old?.position
      if (pos && old?.stateId !== next?.stateId) this.removeKey(`block:${blockKey(pos)}`)
    })
    this.on('entityGone', (entity: EntityView) => this.removeKey(`entity:${entity.id}`))
    this.on('chunkColumnUnload', () => this.invalidate())
    this.on('game', () => { if (this.dimension !== scanner.bot.game?.dimension) this.invalidate() })
    this.on('respawn', () => this.invalidate())
    this.on('death', () => this.invalidate())
  }
  private on(name: string, fn: (...args: any[]) => void): void { // EventEmitter's heterogeneous dependency events.
    this.scanner.bot.on(name, fn); this.listeners.push(() => this.scanner.bot.removeListener(name, fn))
  }
  private removeKey(key: string): void { const id = this.keys.get(key); if (id) this.entries.delete(id); this.keys.delete(key) }
  invalidate(): void { this.entries.clear(); this.keys.clear(); this.dimension = this.scanner.bot.game?.dimension; this.scanner.invalidate() }
  close(): void { this.closed = true; this.invalidate(); for (const remove of this.listeners) remove(); this.listeners.length = 0 }
  private ready(): void {
    if (this.closed) throw new AdapterError('OBJECT_STALE', 'Observation session ended')
    this.scanner.assertReady()
    if (this.dimension !== this.scanner.bot.game?.dimension) this.invalidate()
  }
  private save(entry: Omit<Entry, 'id' | 'created' | 'dimension'>): Entry {
    this.ready()
    const old = this.entries.get(this.keys.get(entry.key) ?? '')
    if (old && this.clock() - old.created < this.scanner.config.objectTtlMs && old.name === entry.name &&
      old.stateId === entry.stateId && old.entity === entry.entity && old.uuid === entry.uuid && old.type === entry.type) return old
    this.removeKey(entry.key)
    while (this.entries.size >= this.scanner.config.maxObjects) this.removeKey(this.entries.values().next().value!.key)
    const current: Entry = { ...entry, pos: { ...entry.pos }, id: `obj-${this.scanner.sessionId}-${randomUUID()}`,
      created: this.clock(), dimension: this.scanner.bot.game!.dimension! }
    this.entries.set(current.id, current); this.keys.set(current.key, current.id); return current
  }
  block(block: BlockView): WorldObject {
    const result = this.scanner.describe(block)
    if (isAir(block)) return result
    const entry = this.save({ key: `block:${blockKey(block.position)}`, type: 'BLOCK', pos: block.position, stateId: block.stateId, name: block.name })
    return { ...result, object_id: entry.id, reference_age_ms: Math.max(0, this.clock() - entry.created), reference_ttl_ms: this.scanner.config.objectTtlMs }
  }
  entity(e: EntityView): WorldObject {
    const pos = position(e.position)
    if (!pos || !Number.isSafeInteger(e.id) || e.isValid === false) throw new AdapterError('OBJECT_NOT_FOUND', 'Entity is not currently tracked')
    const entry = this.save({ key: `entity:${e.id}`, type: classify(e), name: e.name ?? e.username ?? 'unknown', pos, entity: e, entityId: e.id, uuid: e.uuid })
    const height = (e as { height?: number }).height
    return { object_id: entry.id, type: entry.type, name: entry.name, entity_id: e.id!, username: e.username ?? null,
      session_id: this.scanner.sessionId, dimension: entry.dimension, position: pos, distance: distance(this.scanner.bot.entity!.position!, pos),
      visibility: typeof height === 'number' && height > 0 && height <= 16 ? this.scanner.visibility({ ...pos, y: pos.y + height / 2 }) : 'UNKNOWN',
      observed_at: timestamp(), freshness: 'CLIENT_CACHE', reference_age_ms: Math.max(0, this.clock() - entry.created), reference_ttl_ms: this.scanner.config.objectTtlMs }
  }
  resolve(id: string): WorldObject {
    const { entry, block } = this.validate(id)
    return block ? { ...this.block(block), object_id: entry.id } : this.entity(entry.entity!)
  }
  resolveBlock(id: string): BlockView {
    const result = this.validate(id)
    if (!result.block) throw new AdapterError('UNSUPPORTED_BLOCK', 'Interaction requires a block reference')
    return result.block
  }
  private validate(id: string): { entry: Entry; block?: BlockView } {
    this.ready()
    if (!id.startsWith(`obj-${this.scanner.sessionId}-`)) throw new AdapterError(id.startsWith('obj-') ? 'OBJECT_STALE' : 'OBJECT_NOT_FOUND', 'Object does not belong to this observation session')
    const e = this.entries.get(id)
    if (!e || this.clock() - e.created >= this.scanner.config.objectTtlMs || e.dimension !== this.scanner.bot.game?.dimension) {
      if (e) this.removeKey(e.key)
      throw new AdapterError('OBJECT_STALE', 'Object reference expired or was invalidated; observe again')
    }
    if (e.type === 'BLOCK') {
      const block = this.scanner.read(e.pos)
      if (!block) { this.removeKey(e.key); throw new AdapterError('CHUNK_NOT_LOADED', 'Object chunk is no longer loaded') }
      if (isAir(block)) { this.removeKey(e.key); throw new AdapterError('OBJECT_NOT_FOUND', 'Block no longer exists') }
      if (block.name !== e.name || block.stateId !== e.stateId || !samePosition(block.position, e.pos)) {
        this.removeKey(e.key); throw new AdapterError('OBJECT_STALE', 'Block type or state changed')
      }
      return { entry: e, block }
    }
    const entity = this.scanner.bot.entities?.[String(e.entityId)]
    if (!entity || entity.isValid === false) { this.removeKey(e.key); throw new AdapterError('OBJECT_NOT_FOUND', 'Entity is no longer tracked') }
    if (entity !== e.entity || entity.uuid !== e.uuid || entity.id !== e.entityId || classify(entity) !== e.type ||
      (entity.name ?? entity.username ?? 'unknown') !== e.name || !position(entity.position)) {
      this.removeKey(e.key); throw new AdapterError('OBJECT_STALE', 'Entity identity or data changed')
    }
    return { entry: e }
  }
}
