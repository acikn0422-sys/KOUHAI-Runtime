import type { EventEmitter } from 'node:events'
import type { BotOptions } from 'mineflayer'

export type State = 'DISCONNECTED' | 'CONNECTING' | 'SPAWNED' | 'READY' | 'STOPPING' | 'FAILED'
export type Permission = 'Observer' | 'Companion'
export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }
export type Position = { x: number; y: number; z: number }
export interface EntityView {
  id?: number
  uuid?: string
  username?: string
  name?: string
  type?: string
  position?: Position
  yaw?: number
  pitch?: number
  isValid?: boolean
}
export interface PlayerView {
  username?: string
  uuid?: string
  ping?: number
  gamemode?: number
}
// The only dependency boundary. Runtime properties can be absent before plugin injection.
// Movement is isolated in navigation-driver.ts; IPC never exposes raw Bot methods.
export interface BotPort extends EventEmitter {
  username?: string
  version?: string
  entity?: EntityView
  players?: Record<string, PlayerView>
  entities?: Record<string, EntityView>
  game?: { dimension?: string; minY?: number; height?: number }
  health?: number
  food?: number
  foodSaturation?: number
  chat?: (message: string) => void
  quit?: (reason: string) => void
  end: (reason: string) => void
  _client?: { socket?: { destroy: () => void } }
}
export type BotFactory = (options: BotOptions) => BotPort
export type ErrorCode =
  | 'INVALID_JSON' | 'INVALID_REQUEST' | 'UNSUPPORTED_SCHEMA' | 'INPUT_TOO_LONG'
  | 'UNKNOWN_METHOD' | 'INVALID_PARAMS' | 'PERMISSION_DENIED' | 'NOT_READY'
  | 'CONNECT_FAILED' | 'CONNECT_TIMEOUT' | 'CONNECTION_LOST' | 'KICKED'
  | 'CANCELLED' | 'BUSY' | 'CONFLICT' | 'DISCONNECT_TIMEOUT' | 'CHAT_FAILED'
  | 'RATE_LIMITED' | 'DUPLICATE_REQUEST_ID' | 'REQUEST_LIMIT' | 'SHUTTING_DOWN'
  | 'INTERNAL_ERROR'
  | 'CHUNK_NOT_LOADED' | 'OBJECT_NOT_FOUND' | 'OBJECT_STALE' | 'OUT_OF_RANGE'
  | 'INTERACTION_TIMEOUT' | 'UNSUPPORTED_BLOCK' | 'STATE_UNVERIFIED'
  | 'NAVIGATION_BUSY' | 'NAVIGATION_UNAVAILABLE' | 'NAVIGATION_FAILED' | 'DISTANCE_LIMIT'
  | 'TARGET_LOST' | 'WORLD_CHANGED' | 'NO_PATH' | 'PATH_TIMEOUT' | 'NAVIGATION_TIMEOUT'
  | 'STUCK' | 'REPLAN_LIMIT' | 'SAFETY_VIOLATION' | 'GOAL_NOT_REACHED'
export class AdapterError extends Error {
  constructor(readonly code: ErrorCode, message: string) { super(message) }
}
export function errorData(error: unknown): { code: ErrorCode; message: string } {
  return error instanceof AdapterError
    ? { code: error.code, message: error.message }
    : { code: 'INTERNAL_ERROR', message: 'Unexpected adapter failure' }
}
export const finite = (value: unknown): number | null =>
  typeof value === 'number' && Number.isFinite(value) ? value : null
export const text = (value: unknown, max = 256): string | null =>
  typeof value === 'string' ? value.slice(0, max) : null
export function position(value: Position | undefined): Position | null {
  return value && [value.x, value.y, value.z].every(v => finite(v) !== null)
    ? { x: value.x, y: value.y, z: value.z } : null
}
export const timestamp = (): string => new Date().toISOString()
export type Emit = (event: string, data: Json, sessionId: string | null) => void
