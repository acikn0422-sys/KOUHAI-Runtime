import { AdapterError, type Permission, type Position } from './types.js'
import { type Capability, type WorldConfig } from './world-config.js'
export function validateCapabilities(permission: Permission, requested: unknown, config: WorldConfig): Capability[] {
  if (!Array.isArray(requested) || requested.length > 2 || requested.some(c => !['container.inspect', 'world.interact'].includes(c)) || new Set(requested).size !== requested.length) throw new AdapterError('INVALID_PARAMS', 'Invalid capabilities')
  if (requested.length && (permission !== 'Companion' || requested.some(c => !config.capabilities.includes(c)))) throw new AdapterError('PERMISSION_DENIED', 'Capabilities require Companion and an explicit trusted startup allowance')
  return [...requested].sort() as Capability[]
}
export class PermissionGuard {
  private live = true
  constructor(private readonly grants: readonly Capability[], private readonly config: WorldConfig, private readonly ready: () => boolean) {}
  revoke(): void { this.live = false }
  check(capability: Capability, dimension: string, p: Position): void {
    if (!this.live || !this.grants.includes(capability)) throw new AdapterError('PERMISSION_DENIED', `Missing capability: ${capability}`)
    if (!this.ready()) throw new AdapterError('NOT_READY', 'Action requires READY state')
    if (!this.config.regions.some(r => r.dimension === dimension && (['x','y','z'] as const).every(k => p[k] >= r.min[k] && p[k] <= r.max[k]))) throw new AdapterError('PERMISSION_DENIED', 'Target is outside configured test regions')
  }
}
