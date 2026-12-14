import { loadWorldConfig } from './world-config.js'
import type { Writable } from 'node:stream'
import { createBot } from 'mineflayer'
import { IpcServer } from './ipc.js'
import type { BotPort } from './types.js'

export async function main(output: Writable): Promise<number> {
  if (process.argv.length !== 2) {
    console.error('Usage: node ipc.cjs (NDJSON stdin/stdout; see MC-001-PROTOCOL.md)')
    return process.argv[2] === '--help' && process.argv.length === 3 ? 0 : 1
  }
  const server = new IpcServer(process.stdin, output,
    options => createBot(options) as unknown as BotPort, process, undefined, undefined, loadWorldConfig())
  const fatal = () => { console.error('[MC-001] Unexpected runtime failure; shutting down'); void server.close(1) }
  process.once('uncaughtException', fatal)
  process.once('unhandledRejection', fatal)
  const code = await server.done
  process.removeListener('uncaughtException', fatal)
  process.removeListener('unhandledRejection', fatal)
  return code
}
