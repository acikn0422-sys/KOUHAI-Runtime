import { readFileSync, statSync } from 'node:fs'
import { AdapterError, type Position } from './types.js'
export type Capability = 'container.inspect' | 'world.interact'
export interface TestRegion { dimension: string; min: Position; max: Position }
export interface WorldConfig {
  maxRadius: number; maxResults: number; maxCells: number; batchCells: number; scanIntervalMs: number
  objectTtlMs: number; maxObjects: number; maxEntities: number; reach: number
  timeoutMs: number; actionIntervalMs: number; capabilities: Capability[]; regions: TestRegion[]
}
export const defaults: WorldConfig = { maxRadius: 16, maxResults: 32, maxCells: 40000, batchCells: 256,
  scanIntervalMs: 250, objectTtlMs: 30000, maxObjects: 2048, maxEntities: 512, reach: 4,
  timeoutMs: 3000, actionIntervalMs: 500, capabilities: [], regions: [] }
const bounds: Record<string, [number, number]> = {
  maxRadius: [1, 32], maxResults: [1, 128], maxCells: [1, 274625], batchCells: [1, 512],
  scanIntervalMs: [50, 60000], objectTtlMs: [100, 60000], maxObjects: [1, 4096],
  maxEntities: [1, 2048], reach: [1, 4], timeoutMs: [100, 10000], actionIntervalMs: [100, 60000]
}
export function record(v: unknown): v is Record<string, unknown> { return typeof v === 'object' && v !== null && !Array.isArray(v) }
export function invalid(message: string): never { throw new AdapterError('INVALID_PARAMS', message) }
export function coordinate(p: Record<string, unknown>): Position {
  for (const k of ['x', 'y', 'z']) if (!Number.isSafeInteger(p[k]) || Math.abs(p[k] as number) > (k === 'y' ? 2048 : 29999984)) invalid('Expected bounded integer block coordinates')
  return { x: p.x as number, y: p.y as number, z: p.z as number }
}
export function worldConfig(raw: unknown = {}): WorldConfig {
  if (!record(raw)) invalid('World configuration must be an object')
  if (Object.keys(raw).some(k => !Object.hasOwn(bounds, k) && !['capabilities', 'regions'].includes(k))) invalid('Unknown world configuration key')
  const cfg = { ...defaults, ...raw } as WorldConfig
  for (const [key, [min, max]] of Object.entries(bounds)) {
    const n = cfg[key as keyof WorldConfig]
    if (typeof n !== 'number' || !Number.isInteger(n) || n < min || n > max) invalid(`Invalid world limit: ${key}`)
  }
  if (!Array.isArray(cfg.capabilities) || cfg.capabilities.some(c => !['container.inspect', 'world.interact'].includes(c)) || new Set(cfg.capabilities).size !== cfg.capabilities.length) invalid('Invalid capabilities')
  if (!Array.isArray(cfg.regions) || cfg.regions.length > 16) invalid('Expected at most 16 test regions')
  for (const r of cfg.regions) {
    if (!record(r) || Object.keys(r).some(k => !['dimension', 'min', 'max'].includes(k)) || typeof r.dimension !== 'string' || r.dimension.length > 128 || !r.dimension || !record(r.min) || !record(r.max)) invalid('Invalid test region')
    const min = coordinate(r.min), max = coordinate(r.max)
    for (const k of ['x', 'y', 'z'] as const) if (min[k] > max[k] || max[k] - min[k] > 64) invalid('Test regions must be ordered and at most 65 blocks per axis')
  }
  return structuredClone(cfg)
}
export function loadWorldConfig(): WorldConfig {
  const path = process.env.KOUHAI_MC_CONFIG
  if (!path) return worldConfig()
  if (statSync(path).size > 16384) invalid('Configuration file exceeds 16 KiB')
  return worldConfig(JSON.parse(readFileSync(path, 'utf8')))
}
