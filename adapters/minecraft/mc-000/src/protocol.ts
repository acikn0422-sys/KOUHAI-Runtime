import { worldMethods, validateWorld, type WorldMethod } from './world-params.js'
import { AdapterError } from './types.js'
import { validateNavigation } from './navigation-params.js'

export const MAX_INPUT_BYTES = 16384
export const MAX_REQUESTS = 10000
export const MAX_PENDING = 32
export const methods = ['get_status', 'get_snapshot', 'get_players', 'send_chat', 'connect', 'disconnect', 'shutdown',
  'move_to', 'look_at', 'follow_player', 'stop_movement', 'get_navigation_status', ...worldMethods] as const
export type Method = typeof methods[number]
export interface Request {
  schema_version: 1
  kind: 'request'
  request_id: string
  method: Method
  params: Record<string, unknown>
}
const forbidden = new Set(['move', 'moveTo', 'follow', 'pathfind', 'goto', 'jump', 'look',
  'set_control_state', 'setControlState', 'dig', 'break_block', 'destroy_block', 'place', 'place_block',
  'placeBlock', 'attack', 'use_item', 'activate_block', 'open_door', 'tower', 'parkour', 'sprint',
  'equip', 'drop', 'inventory_click', 'command', 'transfer', 'withdraw', 'deposit', 'toss', 'openContainer', 'activateBlock', 'activateItem', 'clickWindow'])
export function object(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}
export function requestId(value: unknown): string | null {
  return object(value) && typeof value.request_id === 'string' && /^[A-Za-z0-9_.:-]{1,128}$/.test(value.request_id)
    ? value.request_id : null
}
function keys(value: Record<string, unknown>, allowed: string[], code: 'INVALID_REQUEST' | 'INVALID_PARAMS'): void {
  if (Object.keys(value).some(key => !allowed.includes(key))) throw new AdapterError(code, 'Unexpected field')
}
export function parseRequest(value: unknown): Request {
  if (!object(value) || !requestId(value) || value.kind !== 'request' || typeof value.method !== 'string') {
    throw new AdapterError('INVALID_REQUEST', 'Expected request envelope with a valid request_id and method')
  }
  if (value.schema_version !== 1) throw new AdapterError('UNSUPPORTED_SCHEMA', 'schema_version must be 1')
  keys(value, ['schema_version', 'kind', 'request_id', 'method', 'params'], 'INVALID_REQUEST')
  if (forbidden.has(value.method)) throw new AdapterError('PERMISSION_DENIED', 'Raw movement and world modification methods are forbidden')
  if (!(methods as readonly string[]).includes(value.method)) throw new AdapterError('UNKNOWN_METHOD', 'Unknown method')
  const params = value.params ?? {}
  if (!object(params) || value.params === null) throw new AdapterError('INVALID_PARAMS', 'params must be an object')
  if ((worldMethods as readonly string[]).includes(value.method)) {
    validateWorld(value.method as WorldMethod, params)
    return { schema_version: 1, kind: 'request', request_id: value.request_id as string, method: value.method as Method, params }
  }
  switch (value.method) {
    case 'connect':
      keys(params, ['port', 'test_world', 'permission', 'capabilities'], 'INVALID_PARAMS')
      if (params.capabilities !== undefined && (!Array.isArray(params.capabilities) || params.capabilities.length > 2 || params.capabilities.some(c => !['container.inspect', 'world.interact'].includes(c)) || new Set(params.capabilities).size !== params.capabilities.length)) throw new AdapterError('INVALID_PARAMS', 'Invalid capabilities')
      if (params.permission !== undefined && !['Observer', 'Companion'].includes(params.permission as string)) {
        throw new AdapterError('INVALID_PARAMS', 'permission must be Observer or Companion')
      }
      if (!Number.isInteger(params.port) || (params.port as number) < 1 || (params.port as number) > 65535 || params.test_world !== true) {
        throw new AdapterError('INVALID_PARAMS', 'connect requires port (1..65535) and test_world: true')
      }
      break
    case 'move_to': case 'look_at': case 'follow_player':
      validateNavigation(value.method, params)
      break
    case 'stop_movement':
      keys(params, ['session_id', 'task_id', 'emergency'], 'INVALID_PARAMS')
      for (const field of ['session_id', 'task_id']) {
        if (params[field] !== undefined && (typeof params[field] !== 'string' || !(params[field] as string).length || (params[field] as string).length > 128)) {
          throw new AdapterError('INVALID_PARAMS', `${field} must be a nonempty string of at most 128 characters`)
        }
      }
      if (params.task_id !== undefined && params.session_id === undefined) throw new AdapterError('INVALID_PARAMS', 'Scoped stop requires session_id')
      if (params.emergency !== undefined && typeof params.emergency !== 'boolean') throw new AdapterError('INVALID_PARAMS', 'emergency must be boolean')
      break
    case 'send_chat':
      keys(params, ['message', 'session_id'], 'INVALID_PARAMS')
      if (typeof params.message !== 'string' || typeof params.session_id !== 'string' || params.session_id.length > 128) {
        throw new AdapterError('INVALID_PARAMS', 'send_chat requires message and current session_id')
      }
      break
    default: keys(params, [], 'INVALID_PARAMS')
  }
  return { schema_version: 1, kind: 'request', request_id: value.request_id as string,
    method: value.method as Method, params }
}

// Byte-oriented framing preserves split UTF-8 and bounds an unterminated line.
export class LineDecoder {
  private pending: Buffer = Buffer.alloc(0)
  private discarding = false
  constructor(private readonly line: (value: unknown) => void, private readonly error: (error: AdapterError) => void) {}
  push(chunk: Buffer): void {
    let start = 0
    while (start < chunk.length) {
      const end = chunk.indexOf(10, start)
      const part = chunk.subarray(start, end === -1 ? chunk.length : end)
      if (!this.discarding) {
        if (this.pending.length + part.length > MAX_INPUT_BYTES) {
          this.pending = Buffer.alloc(0)
          this.discarding = true
          this.error(new AdapterError('INPUT_TOO_LONG', `Input line exceeds ${MAX_INPUT_BYTES} bytes`))
        } else this.pending = Buffer.concat([this.pending, part])
      }
      if (end === -1) return
      if (!this.discarding) this.consume()
      this.pending = Buffer.alloc(0)
      this.discarding = false
      start = end + 1
    }
  }
  private consume(): void {
    let value: unknown
    try {
      const decoded = new TextDecoder('utf-8', { fatal: true }).decode(this.pending)
      value = JSON.parse(decoded)
    } catch {
      this.error(new AdapterError('INVALID_JSON', 'Expected one UTF-8 JSON object per line'))
      return
    }
    this.line(value)
  }
  end(): void {
    if (this.pending.length && !this.discarding) this.consume()
    this.pending = Buffer.alloc(0)
    this.discarding = false
  }
}
