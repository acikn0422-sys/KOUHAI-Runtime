'use strict'
const { EventEmitter } = require('node:events')
const { PassThrough, Writable } = require('node:stream')
const { ConnectionManager } = require('../../dist/connection.js')
const { IpcServer } = require('../../dist/ipc.js')

class FakeBot extends EventEmitter {
  constructor() {
    super()
    this.username = 'Kouhai'
    this.version = '26.1'
    this.entity = { id: 1, type: 'player', username: 'Kouhai', position: { x: -1.5, y: 64, z: 2 }, yaw: 0.5, pitch: -0.2 }
    this.game = {}
    this.players = {}
    this.entities = {}
    this.chats = []
    this.quits = 0
    this.destroyed = 0
    this._client = { socket: { destroy: () => { this.destroyed++ } } }
    this.quit = () => { this.quits++; this.emit('end', 'quit') }
    this.end = () => this.quit()
    this.chat = message => { this.chats.push(message) }
  }
  ready() {
    this.emit('login')
    this.game.dimension = 'overworld'
    this.emit('game')
    this.emit('forcedMove')
    this.emit('spawn')
    this.health = 20
    this.food = 20
    this.emit('health')
  }
}
function managerFixture(settings = { connectTimeoutMs: 2000, stopTimeoutMs: 20 }) {
  const bots = [], events = [], options = []
  let time = 0
  const manager = new ConnectionManager(config => {
    options.push(config)
    const bot = new FakeBot()
    bots.push(bot)
    return bot
  }, (event, data, session) => events.push({ event, data, session }), settings, () => time)
  return { manager, bots, events, options, advance: ms => { time += ms } }
}
function request(id, method, params = {}) {
  return { schema_version: 1, kind: 'request', request_id: id, method, params }
}
function ipcFixture(settings = { connectTimeoutMs: 2000, stopTimeoutMs: 20 }) {
  const input = new PassThrough(), signals = new EventEmitter(), frames = [], bots = []
  const output = new Writable({ write(chunk, _encoding, callback) {
    frames.push(JSON.parse(chunk.toString()))
    callback()
  } })
  const server = new IpcServer(input, output, () => {
    const bot = new FakeBot()
    bots.push(bot)
    return bot
  }, signals, settings)
  return { input, output, signals, frames, bots, server,
    send: (id, method, params) => input.write(JSON.stringify(request(id, method, params)) + '\n'),
    responses: () => frames.filter(frame => frame.kind === 'response') }
}
const turn = () => new Promise(resolve => setImmediate(resolve))
module.exports = { FakeBot, managerFixture, ipcFixture, request, turn }
