import type { Vec3 } from 'vec3'
import type { BotPort, Json, Position } from './types.js'
export type Visibility = 'VISIBLE' | 'OCCLUDED' | 'UNKNOWN'
export type ObjectType = 'BLOCK' | 'PLAYER' | 'MOB' | 'DROPPED_ITEM' | 'OTHER_ENTITY'
export interface BlockView {
  name: string; position: Position; stateId: number; type: number
  shapes?: number[][]
  getProperties(): Record<string, string | number | boolean>
}
export interface ItemView { name: string; count: number; type: number; metadata?: number; stackSize?: number; displayName?: string }
export interface WindowView { id: number; type: string; inventoryStart: number; inventoryEnd: number; slots: (ItemView | null)[] }
export interface WorldPort extends BotPort {
  blockAt?: (point: Vec3, extraInfo?: boolean) => BlockView | null
  registry?: { blocksByName: Record<string, unknown> }
  inventory?: { slots: (ItemView | null)[] }
  heldItem?: ItemView | null
  currentWindow?: WindowView | null
  closeWindow?: (window: WindowView) => Promise<void>
  activateBlock?: (block: BlockView) => Promise<void>
  look?: (yaw: number, pitch: number, force?: boolean) => Promise<void>
  supportFeature?: (name: string) => boolean
}
export interface WorldObject extends Record<string, Json> {
  object_id: string | null; type: ObjectType; session_id: string; dimension: string
  position: Position; distance: number; visibility: Visibility; observed_at: string
  freshness: 'CLIENT_CACHE'; name: string
}
export const samePosition = (a: Position, b: Position): boolean => a.x === b.x && a.y === b.y && a.z === b.z
export const blockKey = (p: Position): string => `${p.x},${p.y},${p.z}`
