import { EventNormalizer } from './events.js'
import { type BotPort, type EntityView, type Json, type PlayerView, type Position,
  finite, position, text, timestamp } from './types.js'

const PLAYER_LIMIT = 256
const ENTITY_LIMIT = 512
export function emptyPlayers(sessionId: string | null): Json {
  return { session_id: sessionId, captured_at: timestamp(), observed_at: null,
    online_players: null, online_total: null, online_truncated: false,
    visible_players: null, visible_entities: null, visible_total: null, visible_truncated: false }
}
export function emptySnapshot(sessionId: string | null): Json {
  return { session_id: sessionId, captured_at: timestamp(), self: {
    username: null, position: null, yaw: null, pitch: null, observed_at: null,
    dimension: null, dimension_observed_at: null,
    vitals: { health: null, food: null, saturation: null, observed_at: null }
  }, players: emptyPlayers(sessionId),
  visibility: 'server_tracked_entities; not line_of_sight or whole_world', orientation: 'mineflayer_radians' }
}
export class PresenceTracker {
  private readonly online = new Map<string, PlayerView>()
  private known = false
  private observedAt: string | null = null
  seed(players: Record<string, PlayerView> | undefined): void {
    if (!players) return
    this.clear()
    this.known = true
    for (const [name, player] of Object.entries(players)) this.add({ ...player, username: player.username ?? name })
    this.observedAt = timestamp()
  }
  add(player: PlayerView): void {
    if (typeof player.username !== 'string') return
    this.online.set(player.username, {
      username: text(player.username)!, uuid: text(player.uuid) ?? undefined,
      ping: finite(player.ping) ?? undefined, gamemode: finite(player.gamemode) ?? undefined
    })
    this.known = true
    this.observedAt = timestamp()
  }
  remove(player: PlayerView): void {
    if (player.username) this.online.delete(player.username)
    this.observedAt = timestamp()
  }
  read(): Json {
    return { observed_at: this.observedAt,
      online_players: this.known ? [...this.online.values()].sort((a, b) =>
        a.username!.localeCompare(b.username!)).slice(0, PLAYER_LIMIT).map(p => ({
        username: p.username ?? null, uuid: p.uuid ?? null, ping_ms: p.ping ?? null,
        game_mode: p.gamemode ?? null
      })) : null,
      online_total: this.known ? this.online.size : null,
      online_truncated: this.online.size > PLAYER_LIMIT }
  }
  clear(): void { this.online.clear(); this.known = false; this.observedAt = null }
}

export class WorldObserver {
  private readonly entities = new Map<number, EntityView>()
  private poseKnown = false
  private entitiesKnown = false
  private healthKnown = false
  private poseAt: string | null = null
  private healthAt: string | null = null
  private dimensionAt: string | null = null
  private lastPose = ''
  private dimension: string | null = null
  constructor(private readonly bot: BotPort) {}
  resetWorld(): void {
    this.entities.clear()
    this.entitiesKnown = false
    this.poseKnown = false
    this.poseAt = null
    this.lastPose = ''
  }
  setDimension(): boolean {
    const value = text(this.bot.game?.dimension)
    if (value === this.dimension) return false
    this.dimension = value
    this.dimensionAt = timestamp()
    this.resetWorld()
    return true
  }
  markPosition(): void { this.poseKnown = true; this.entitiesKnown = true }
  markHealth(): void { this.healthKnown = true; this.healthAt = timestamp() }
  add(entity: EntityView): void {
    if (finite(entity.id) !== null) this.entities.set(entity.id!, entity)
  }
  remove(entity: EntityView): void { if (entity.id !== undefined) this.entities.delete(entity.id) }
  pose(): { position: Position | null; yaw: number | null; pitch: number | null; observed_at: string | null } {
    const entity = this.poseKnown ? this.bot.entity : undefined
    const result = { position: position(entity?.position), yaw: finite(entity?.yaw), pitch: finite(entity?.pitch) }
    const serialized = JSON.stringify(result)
    if (this.poseKnown && serialized !== this.lastPose) {
      this.lastPose = serialized
      this.poseAt = timestamp()
    }
    return { ...result, observed_at: this.poseAt }
  }
  health(): Json {
    return { health: this.healthKnown ? finite(this.bot.health) : null,
      food: this.healthKnown ? finite(this.bot.food) : null,
      saturation: this.healthKnown ? finite(this.bot.foodSaturation) : null,
      observed_at: this.healthAt }
  }
  ready(): boolean { return this.poseKnown && this.pose().position !== null && this.dimension !== null }
  hasDimension(): boolean { return this.dimension !== null }
  self(): Json {
    return { username: text(this.bot.username), ...this.pose(),
      dimension: this.dimension, dimension_observed_at: this.dimensionAt, vitals: this.health() }
  }
  visible(): { [key: string]: Json } {
    if (!this.entitiesKnown) return {
      visible_players: null, visible_entities: null, visible_total: null, visible_truncated: false
    }
    const origin = this.pose().position
    const entities = [...this.entities.values()].filter(e =>
      e.id !== this.bot.entity?.id && e.isValid !== false).sort((a, b) => a.id! - b.id!)
    const values = entities.slice(0, ENTITY_LIMIT).map(e => {
      const pos = position(e.position)
      return { entity_id: e.id ?? null, uuid: text(e.uuid), username: text(e.username),
        name: text(e.name), type: text(e.type), position: pos,
        distance: origin && pos ? finite(Math.hypot(pos.x - origin.x, pos.y - origin.y, pos.z - origin.z)) : null }
    })
    return { visible_players: values.filter(e => e.type === 'player' || e.username !== null),
      visible_entities: values.filter(e => e.type !== 'player' && e.username === null),
      visible_total: entities.length, visible_truncated: entities.length > ENTITY_LIMIT }
  }
}

// Owns only its listeners and timer; detached snapshots contain no Mineflayer references.
export class SnapshotBuilder {
  readonly presence = new PresenceTracker()
  readonly world: WorldObserver
  private readonly listeners: (() => void)[] = []
  private readonly timer: ReturnType<typeof setInterval>
  private lastPose = ''
  private lastHealth = ''
  private closed = false
  constructor(private readonly bot: BotPort, readonly sessionId: string,
    private readonly events: EventNormalizer, private readonly onReadyData: () => void,
    private readonly onWorldReset: (requiresSpawn: boolean) => void, sampleMs = 250) {
    this.world = new WorldObserver(bot)
    this.presence.seed(bot.players)
    this.world.setDimension()
    for (const entity of Object.values(bot.entities ?? {})) this.world.add(entity)
    this.on('login', () => this.presence.seed(bot.players))
    this.on('playerJoined', (player: PlayerView) => {
      this.presence.add(player)
      events.publish('player_joined', { username: text(player.username), uuid: text(player.uuid) })
    })
    this.on('playerUpdated', (player: PlayerView) => this.presence.add(player))
    this.on('playerLeft', (player: PlayerView) => {
      this.presence.remove(player)
      events.publish('player_left', { username: text(player.username), uuid: text(player.uuid) })
    })
    this.on('entitySpawn', (entity: EntityView) => this.world.add(entity))
    this.on('entityMoved', (entity: EntityView) => this.world.add(entity))
    this.on('entityGone', (entity: EntityView) => this.world.remove(entity))
    this.on('game', () => {
      const hadDimension = this.world.hasDimension()
      if (this.world.setDimension()) {
        this.resetEvents()
        this.onWorldReset(hadDimension)
        events.publish('world_changed', { dimension: text(bot.game?.dimension) })
      }
      this.onReadyData()
    })
    this.on('respawn', () => this.resetWorld())
    this.on('death', () => { this.resetWorld(); events.publish('death', {}) })
    this.on('forcedMove', () => { this.world.markPosition(); this.sample(); this.onReadyData() })
    this.on('health', () => { this.world.markHealth(); this.sample() })
    this.on('chat', (username: string, message: string) => events.publish('chat_received', {
      username: text(username), message: text(message, 2048),
      truncated: typeof message === 'string' && message.length > 2048,
      self: username === bot.username
    }))
    this.timer = setInterval(() => this.sample(), sampleMs)
  }
  private on<T extends unknown[]>(event: string, handler: (...args: T) => void): void {
    this.bot.on(event, handler)
    this.listeners.push(() => this.bot.removeListener(event, handler))
  }
  private resetEvents(): void {
    this.events.clearPending()
    this.lastPose = ''
    this.lastHealth = ''
  }
  private resetWorld(): void {
    this.world.resetWorld()
    this.resetEvents()
    this.onWorldReset(true)
  }
  private sample(): void {
    if (this.closed) return
    const pose = this.world.pose()
    const poseKey = JSON.stringify([pose.position, pose.yaw, pose.pitch])
    if (pose.position && poseKey !== this.lastPose) {
      this.lastPose = poseKey
      this.events.publish('position_changed', pose)
    }
    const health = this.world.health()
    // Exclude observation time from the equality test.
    const { observed_at: _, ...vitals } = health as Record<string, Json>
    const key = JSON.stringify(vitals)
    if (vitals.health !== null && key !== this.lastHealth) {
      this.lastHealth = key
      this.events.publish('health_changed', health)
    }
  }
  players(): Json {
    if (this.closed) return emptyPlayers(null)
    return { session_id: this.sessionId, captured_at: timestamp(),
      ...this.presence.read() as Record<string, Json>, ...this.world.visible() }
  }
  snapshot(): Json {
    if (this.closed) return emptySnapshot(null)
    return { session_id: this.sessionId, captured_at: timestamp(),
      self: this.world.self(), players: this.players(),
      visibility: 'server_tracked_entities; not line_of_sight or whole_world',
      orientation: 'mineflayer_radians' }
  }
  close(): void {
    this.closed = true
    clearInterval(this.timer)
    for (const remove of this.listeners) remove()
    this.listeners.length = 0
    this.presence.clear()
    this.world.resetWorld()
  }
}
