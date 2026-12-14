import Foundation

// A socket adapter can assemble lines with NDJSON, match responses by UUID,
// and feed complete event frames / EOF here. No transport is selected in Views.
@MainActor protocol RuntimeClient: AnyObject {
    var mode: Mode { get }
    var receive: ((Data?) -> Void)? { get set }
    func open() async throws
    func exchange(_ request: Data) async throws -> Data
    func close()
}
extension RuntimeClient {
    func call<Input: Codable, Output: Codable>(_ type: String, _ input: Input, id: UUID = UUID()) async throws -> Output {
        let request = Frame(kind: .request, type: type, id: id, mode: mode, body: input)
        let packet = try await Packet(exchange(request.bytes()), expecting: mode)
        guard packet.header.id == id, packet.header.type == type else { throw Fault.INVALID_REQUEST }
        if packet.header.kind == .error { throw try packet.body(Failure.self) }
        guard packet.header.kind == .ok else { throw Fault.INVALID_REQUEST }
        return try packet.body()
    }
}

// Only invoked by the development menu or the test driver, never serialized.
enum Fixture: String, CaseIterable {
    case proactive = "Inject Mock Proactive Message"
    case disconnect = "Simulate Disconnect"
    case reconnect = "Simulate Reconnect"
    case failStream = "Simulate Streaming Failure"
    case failSend = "Fail Next Send"
    case duplicate = "Replay Duplicate Event"
    case reverse = "Inject Out-of-Order Pair"
}

@MainActor final class MockRuntime: RuntimeClient {
    let mode = Mode.MOCK
    var receive: ((Data?) -> Void)?
    private let store: MockStore
    private let now: () -> Date
    private let uuid: () -> UUID
    private let instance: UUID
    private let automatic: Bool
    private var connected = false, ready = false, subscribed = false
    private var failStream = false, failSend = false
    private var replay: Data?
    private struct Job {
        var op: Operation
        let parts: [String]
        var next = 0
        var fail: Bool
    }
    private var jobs: [Job] = []
    private var worker: Task<Void, Never>?

    init(_ directory: PrivateDirectory, automatic: Bool = true, now: @escaping () -> Date = Date.init,
         uuid: @escaping () -> UUID = UUID.init) throws {
        self.now = now
        self.uuid = uuid
        self.automatic = automatic
        instance = uuid()
        store = try MockStore(directory, created: utc(now()))
    }

    func open() async throws {
        ready = false
        subscribed = false
        connected = true
        if automatic { try await Task.sleep(for: .milliseconds(360)) }
        guard connected else { throw Fault.STORE_UNAVAILABLE }
    }
    func close() {
        connected = false
        ready = false
        subscribed = false
    }
    func exchange(_ request: Data) async throws -> Data {
        guard connected else { throw Fault.STORE_UNAVAILABLE }
        let packet: Packet
        do { packet = try Packet(request, expecting: .MOCK) }
        catch {
            close()
            throw error
        }
        let h = packet.header
        func response<T: Codable>(_ value: T, _ kind: Kind = .ok) throws -> Data {
            try Frame(kind: kind, type: h.type, id: h.id, mode: mode, body: value).bytes()
        }
        do {
            guard h.kind == .request, ready || h.type == "status.get" else { throw Fault.INVALID_REQUEST }
            switch h.type {
            case "status.get":
                _ = try packet.body(Empty.self)
                let result = try response(Status(state: .READY, instance_id: instance, session_id: .main,
                    can_stream: true, notification_permission: .UNDETERMINED, service_state: .RUNNING,
                    preferences_revision: store.preferences().revision))
                ready = true
                return result
            case "session.get":
                _ = try packet.body(Empty.self)
                return try response(store.session())
            case "preferences.get":
                _ = try packet.body(Empty.self)
                return try response(store.preferences())
            case "preferences.set":
                return try response(store.update(packet.body()))
            case "notification.request":
                _ = try packet.body(Empty.self)
                return try response(GrantState(notification_permission: .UNDETERMINED))
            case "delivery.ack":
                let delivery = try store.ack(packet.body(), at: utc(now()))
                try emit("delivery.status", delivery)
                return try response(delivery)
            case "send":
                return try response(accept(packet.body(), h.id))
            case "operation.get":
                guard let op = try store.operation(packet.body(Lookup.self).operation_id)
                else { throw Fault.NOT_FOUND }
                return try response(op)
            case "history.page":
                let page = try packet.body(Page.self)
                guard (1...100).contains(page.limit), page.before_seq >= 1 else { throw Fault.INVALID_REQUEST }
                var rows = try store.messages(after: 0, through: page.before_seq - 1, limit: page.limit, reverse: true)
                while true {
                    let result = Paged(messages: rows.reversed(), more: (rows.last?.seq ?? 1) > 1)
                    if let data = try? response(result) { return data }
                    guard rows.count > 1 else { throw Fault.INVALID_REQUEST }
                    rows.removeLast()
                }
            case "history.sync":
                let sync = try packet.body(Sync.self)
                let last = try store.last()
                let high = sync.through_seq ?? last
                guard (1...100).contains(sync.limit), sync.after_seq <= high, high <= last else { throw Fault.INVALID_REQUEST }
                // No suspension between capturing the watermark and subscribing.
                subscribed = true
                var rows = try store.messages(after: sync.after_seq, through: high, limit: sync.limit, reverse: false)
                while true {
                    let cursor = rows.last?.seq ?? sync.after_seq
                    let result = Synced(messages: rows, through_seq: high, next_after_seq: cursor, more: cursor < high)
                    if let data = try? response(result) { return data }
                    guard rows.count > 1 else { throw Fault.INVALID_REQUEST }
                    rows.removeLast()
                }
            default: throw Fault.INVALID_REQUEST
            }
        } catch {
            let code = error as? Fault ?? .STORE_UNAVAILABLE
            return try response(Failure(code: code, retryable: [.STORE_UNAVAILABLE, .STALE_REVISION].contains(code)), .error)
        }
    }

    private func emit<T: Codable>(_ type: String, _ body: T) throws {
        guard connected, ready, subscribed else { return }
        let line = try Frame(kind: .event, type: type, id: uuid(), mode: mode, body: body).bytes()
        if type == "message.committed" { replay = line }
        receive?(line)
    }
    private func accept(_ request: Send, _ id: UUID) throws -> Operation {
        guard validText(request.text) else { throw Fault.INVALID_REQUEST }
        if let prior = try store.operation(id) {
            guard try store.message(prior.user_message_id).text.utf8.elementsEqual(request.text.utf8)
            else { throw Fault.ID_CONFLICT }
            return prior
        }
        if failSend { failSend = false; throw Fault.STORE_UNAVAILABLE }
        let op = Operation(operation_id: id, state: .ACCEPTED, user_message_id: uuid(), reply_id: uuid())
        let user = try store.transaction {
            let message = try store.append(.USER, request.text, cause: id, id: op.user_message_id, at: utc(now()))
            try store.save(op)
            return message
        }
        try emit("message.committed", Committed(message: user))
        let parts: [String]
        if request.text.contains("雨") {
            parts = ["嗯，", "下雨的时候，", "好像连时间", "都会慢一点。", "\n你那边", "也听得见雨声吗？"]
        } else if request.text.contains("晚安") {
            parts = ["晚安。", "今天就到这里吧，", "余下的话，", "明天再慢慢说。"]
        } else if request.text.contains("おはよう") {
            parts = ["おはよう。", "今日も、", "ゆっくり", "始めようね。"]
        } else {
            parts = ["嗯，", "我在听。", "不用急，", "想到哪里", "就说到哪里吧。"]
        }
        jobs.append(Job(op: op, parts: parts, fail: failStream))
        failStream = false
        if automatic && worker == nil {
            worker = Task { [weak self] in
                while let self, !self.jobs.isEmpty {
                    try? await Task.sleep(for: .milliseconds(290))
                    do { try self.step() }
                    catch { self.close(); self.receive?(nil); break }
                }
                self?.worker = nil
            }
        }
        return op
    }

    // advance one deterministic tick; a disconnected client misses the event,
    // but the same SQLite transaction completes and is visible on the next sync.
    func step() throws {
        guard var job = jobs.first else { return }
        let id = job.op.operation_id, reply = job.op.reply_id
        if job.fail && job.next >= 2 {
            job.op.state = .FAILED
            job.op.code = "MODEL_FAILED"
            try store.transaction { try store.save(job.op) }
            jobs.removeFirst()
            try emit("message.failed", Failed(operation_id: id, message_id: reply, code: "MODEL_FAILED", outcome: .FAILED))
        } else if job.next < job.parts.count {
            if job.next == 0 {
                job.op.state = .GENERATING
                try store.transaction { try store.save(job.op) }
            }
            let delta = Delta(operation_id: id, message_id: reply, part: job.next, text: job.parts[job.next])
            job.next += 1
            jobs[0] = job
            try emit("stream.delta", delta)
        } else {
            job.op.state = .COMMITTED
            let message = try store.transaction {
                let result = try store.append(.REACTIVE, job.parts.joined(), cause: id, id: reply, at: utc(now()))
                try store.save(job.op)
                return result
            }
            jobs.removeFirst()
            try emit("message.committed", Committed(message: message))
        }
    }

    func drive(_ fixture: Fixture) throws {
        switch fixture {
        case .disconnect: close(); receive?(nil)
        case .reconnect: break // Client initiates status.get, followed by history.sync.
        case .failStream:
            if jobs.isEmpty { failStream = true } else { jobs[0].fail = true }
        case .failSend: failSend = true
        case .duplicate:
            if subscribed, let replay { receive?(replay) }
            else if subscribed, let last = try store.messages(after: 0, through: store.last(), limit: 1, reverse: true).first {
                try emit("message.committed", Committed(message: last))
            }
        case .proactive, .reverse:
            // Presentation fixture only. No scheduler, real decision or notification.
            let lines = fixture == .proactive ? ["刚才想起你了。今天有没有给自己留一点休息的时间？"] :
                ["窗台上的薄荷长出新叶了。", "很小的两片，挨得很近。"]
            let messages = try store.transaction {
                try lines.map { text in
                    let id = uuid()
                    try store.opportunity(id)
                    return try store.append(.PROACTIVE, text, cause: id, id: uuid(), at: utc(now()))
                }
            }
            for message in messages.reversed() {
                try emit("proactive.decision", ProactiveDecision(opportunity_id: message.cause_id,
                    trigger: .SPONTANEOUS, attempt: 1, decision: .SEND, policy_result: "MOCK_FIXTURE",
                    reason_code: "MANUAL_INJECTION"))
                try emit("message.committed", Committed(message: message))
            }
        }
    }
}
