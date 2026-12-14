import type { Writable } from 'node:stream'

// Writable callbacks, not write() returning true, establish that bytes were flushed.
export class JsonOutput {
  private bytes = 0
  private failed = false
  private stallTimer?: ReturnType<typeof setTimeout>
  private readonly waiters = new Set<() => void>()
  private readonly onError = () => this.fail()
  constructor(private readonly stream: Writable, private readonly fatal: () => void,
    private readonly maxBytes = 1024 * 1024, private readonly stallMs = 5000) {
    stream.on('error', this.onError)
  }
  write(value: unknown): void {
    if (this.failed) return
    const line = JSON.stringify(value) + '\n'
    const size = Buffer.byteLength(line)
    if (this.bytes + size > this.maxBytes) { this.fail(); return }
    this.bytes += size
    this.stallTimer ??= setTimeout(() => this.fail(), this.stallMs)
    try {
      this.stream.write(line, error => {
        this.bytes -= size
        clearTimeout(this.stallTimer)
        this.stallTimer = !this.failed && this.bytes > 0 ? setTimeout(() => this.fail(), this.stallMs) : undefined
        if (error) this.fail()
        if (this.bytes === 0 || this.failed) for (const done of this.waiters) done()
      })
    } catch { this.fail() }
  }
  private fail(): void {
    if (this.failed) return
    this.failed = true
    clearTimeout(this.stallTimer)
    for (const done of this.waiters) done()
    this.fatal()
  }
  flush(timeoutMs = 2000): Promise<boolean> {
    if (this.failed || this.bytes === 0) return Promise.resolve(!this.failed)
    return new Promise(resolve => {
      const done = () => {
        clearTimeout(timer)
        this.waiters.delete(done)
        resolve(!this.failed && this.bytes === 0)
      }
      const timer = setTimeout(done, timeoutMs)
      this.waiters.add(done)
    })
  }
}
