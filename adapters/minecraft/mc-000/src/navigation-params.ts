import { AdapterError, type Position } from './types.js'

export type NavigationMethod = 'move_to' | 'look_at' | 'follow_player'
export interface NavigationParams {
  session_id: string
  target?: Position
  player?: string
  max_distance: number
  radius: number
  timeout_ms: number
}
function invalid(message: string): never { throw new AdapterError('INVALID_PARAMS', message) }
function number(value: unknown, fallback: number, min: number, max: number, name: string): number {
  if (value === undefined) return fallback
  if (typeof value !== 'number' || !Number.isFinite(value) || value < min || value > max) {
    invalid(`${name} must be a finite number in ${min}..${max}`)
  }
  return value
}
export function validateNavigation(method: NavigationMethod, p: Record<string, unknown>): NavigationParams {
  const allowed = ['session_id', 'max_distance', 'timeout_ms',
    ...(method === 'follow_player' ? ['player', 'radius'] : ['x', 'y', 'z', ...(method === 'move_to' ? ['radius'] : [])])]
  if (Object.keys(p).some(k => !allowed.includes(k))) invalid('Unexpected navigation parameter')
  if (typeof p.session_id !== 'string' || !p.session_id.length || p.session_id.length > 128) invalid('Current session_id is required')
  const max_distance = number(p.max_distance, 64, 1, 64, 'max_distance')
  const radius = method === 'look_at' ? 0 : number(p.radius, method === 'follow_player' ? 2 : 1, 1, 4, 'radius')
  if (radius > max_distance) invalid('radius must not exceed max_distance')
  const timeout_ms = number(p.timeout_ms, method === 'follow_player' ? 0 : method === 'look_at' ? 5000 : 30000,
    method === 'follow_player' ? 0 : 100, method === 'follow_player' ? 3600000 : 120000, 'timeout_ms')
  if (!Number.isInteger(timeout_ms) || (timeout_ms > 0 && timeout_ms < 100)) invalid('timeout_ms must be integer, at least 100, or 0 for follow')
  if (method === 'follow_player') {
    if (typeof p.player !== 'string' || !/^[A-Za-z0-9_]{1,16}$/.test(p.player)) invalid('player must be an exact Java username')
    return { session_id: p.session_id, player: p.player, max_distance, radius, timeout_ms }
  }
  for (const axis of ['x', 'y', 'z']) if (p[axis] === undefined) invalid(`${axis} is required`)
  return { session_id: p.session_id, max_distance, radius, timeout_ms, target: {
    x: number(p.x, 0, -29999984, 29999984, 'x'), y: number(p.y, 0, -2048, 2048, 'y'),
    z: number(p.z, 0, -29999984, 29999984, 'z') } }
}
