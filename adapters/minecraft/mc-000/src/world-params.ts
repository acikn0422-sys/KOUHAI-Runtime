import { coordinate, invalid } from './world-config.js'
export const worldMethods = ['get_block', 'find_blocks', 'get_look_target', 'get_entities', 'resolve_object',
  'get_inventory', 'inspect_container', 'interact_block', 'get_interaction_status', 'stop_interaction'] as const
export type WorldMethod = typeof worldMethods[number]
export function validateWorld(method: WorldMethod, p: Record<string, unknown>): void {
  const allowed: Record<WorldMethod, string[]> = {
    get_block: ['x', 'y', 'z'], find_blocks: ['name', 'radius', 'count'], get_look_target: ['max_distance'],
    get_entities: ['radius', 'count'], resolve_object: ['object_id'], get_inventory: [],
    inspect_container: ['session_id', 'object_id', 'timeout_ms'], interact_block: ['session_id', 'object_id', 'timeout_ms'],
    get_interaction_status: [], stop_interaction: ['session_id', 'task_id', 'emergency']
  }
  if (Object.keys(p).some(k => !allowed[method].includes(k))) invalid('Unexpected world method parameter')
  if (method === 'get_block') coordinate(p)
  if (method === 'find_blocks' && (typeof p.name !== 'string' || !/^[a-z0-9_]{1,64}$/.test(p.name))) invalid('name must be an unnamespaced block name')
  for (const k of ['radius', 'count', 'max_distance', 'timeout_ms']) if (p[k] !== undefined && (typeof p[k] !== 'number' || !Number.isInteger(p[k]) || (p[k] as number) < 1)) invalid(`Invalid ${k}`)
  for (const k of ['session_id', 'object_id', 'task_id']) if (p[k] !== undefined && (typeof p[k] !== 'string' || !(p[k] as string).length || (p[k] as string).length > 128)) invalid(`Invalid ${k}`)
  if (['resolve_object', 'inspect_container', 'interact_block'].includes(method) && !p.object_id) invalid('object_id is required')
  if (['inspect_container', 'interact_block'].includes(method) && !p.session_id) invalid('session_id is required')
  if (p.task_id && !p.session_id) invalid('Scoped stop requires session_id')
  if (p.emergency !== undefined && typeof p.emergency !== 'boolean') invalid('emergency must be boolean')
}
