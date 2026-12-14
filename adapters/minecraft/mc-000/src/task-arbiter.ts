import { AdapterError } from './types.js'
// One session owns one movement/view/window/action slot. Claim and release are synchronous.
export class TaskArbiter {
  private owner?: { id: string; kind: 'navigation' | 'interaction' }
  available(kind: 'navigation' | 'interaction'): void {
    if (this.owner) throw new AdapterError(kind === 'navigation' && this.owner.kind === 'navigation' ? 'NAVIGATION_BUSY' : 'BUSY', 'A navigation or interaction task already owns the bot')
  }
  claim(id: string, kind: 'navigation' | 'interaction'): void { this.available(kind); this.owner = { id, kind } }
  release(id: string): void { if (this.owner?.id === id) this.owner = undefined }
}
