import Foundation
import Observation

struct Timeline {
    private(set) var rows: [Message] = []
    private(set) var cursor = 0
    private var ids: [UUID: Int] = [:]
    private var seqs: [Int: UUID] = [:]
    private(set) var streaming = ""
    private var nextPart = 0
    private var interrupted = false
    var newest: Int { rows.last?.seq ?? 0 }
    var inGap: Bool { newest > cursor }

    mutating func start(at high: Int) { cursor = high }
    @discardableResult
    mutating func merge(_ m: Message, mode: Mode) throws -> Bool {
        guard m.mode == mode, (1...maxSequence).contains(m.seq),
              parsedUTC(m.created_at) != nil, validText(m.text) else { throw Fault.INVALID_REQUEST }
        if let prior = ids[m.id] {
            guard prior == m.seq && rows.first(where: { $0.id == m.id }) == m else { throw Fault.ID_CONFLICT }
            return false
        }
        guard seqs[m.seq] == nil else { throw Fault.ID_CONFLICT }
        ids[m.id] = m.seq
        seqs[m.seq] = m.id
        if m.seq > newest { rows.append(m) }
        else { rows.insert(m, at: rows.firstIndex { $0.seq > m.seq } ?? rows.endIndex) }
        while seqs[cursor + 1] != nil { cursor += 1 }
        return true
    }
    mutating func resetStream(discard: Bool = false) {
        streaming = ""
        nextPart = 0
        interrupted = discard
    }
    mutating func add(_ part: Delta, for op: Operation) {
        guard !interrupted, part.operation_id == op.operation_id, part.message_id == op.reply_id,
              ids[op.reply_id] == nil, part.part >= nextPart else { return }
        guard part.part == nextPart, streaming.utf8.count + part.text.utf8.count <= 65536 else {
            resetStream(discard: true)
            return
        }
        nextPart += 1
        streaming += part.text
    }
}

enum Connection: String { case connecting = "连接中", online = "已连接", limited = "受限", offline = "已断开" }

@MainActor @Observable final class Conversation {
    private let client: any RuntimeClient
    private let storage: UIStore
    private(set) var local: DesktopState
    private(set) var timeline = Timeline()
    private(set) var connection = Connection.connecting
    private(set) var status: Status?
    private(set) var preferences = Preferences()
    private(set) var active: Operation?
    private(set) var more = false
    private(set) var loading = false
    private(set) var lastDecision: ProactiveDecision?
    private(set) var lastDelivery: Delivery?
    var issue: String?
    var hint: String?
    var settings = false
    var jump = 0
    #if PROOF
    var readTarget: UUID?
    var observedOffset: CGFloat = 0
    #endif
    private var generation = 0
    private var sessionCreated: String?
    private var backoff = 0
    private var retry: Task<Void, Never>?
    var modeLabel: String { mode == .MOCK ? "Mock Runtime" : "Local Runtime — Test Provider" }
    private var syncing = false
    private var buffered: [Message] = []
    private var unsent: Pending?
    var mode: Mode { client.mode }
    var online: Bool { connection == .online || connection == .limited }
    var canSend: Bool { online && local.pending == nil && validText(local.draft) }
    var busy: Bool { local.pending != nil }
    var canRetry: Bool { unsent?.text == local.draft && online && !busy }
    init(_ client: any RuntimeClient, store: UIStore) throws {
        self.client = client
        storage = store
        local = try store.read()
        client.receive = { [weak self] data in self?.event(data) }
    }
    @discardableResult
    private func persist() -> Bool {
        do { try storage.save(local); return true }
        catch { issue = "无法保存本机草稿或窗口设置，请检查开发目录。"; return false }
    }
    func draft(_ text: String) {
        if text != local.draft {
            local.draft = text
            if unsent != nil { unsent = nil; issue = nil }
            persist()
        }
    }
    func frame(_ value: String) { local.frame = value; persist() }
    func toggleSidebar() { local.collapsed.toggle(); persist() }
    func theme(_ choice: Appearance) { local.appearance = choice; persist() }

    func connect() async {
        if syncing { return }
        retry?.cancel()
        retry = nil
        backoff = 0
        await synchronize()
    }
    private func synchronize() async {
        guard !syncing else { return }
        generation += 1
        let epoch = generation
        connection = .connecting
        issue = nil
        syncing = true
        buffered = []
        defer { if generation == epoch { syncing = false } }
        do {
            try await client.open()
            guard epoch == generation else { return }
            let result: Status = try await client.call("status.get", Empty())
            let p: Preferences = try await client.call("preferences.get", Empty())
            guard epoch == generation, p.valid else { throw Fault.INVALID_REQUEST }
            status = result
            preferences = p
            let session: Session = try await client.call("session.get", Empty())
            guard epoch == generation, parsedUTC(session.created_at) != nil else { throw Fault.INVALID_REQUEST }
            let high = session.last_seq
            if sessionCreated != session.created_at || high < timeline.newest {
                // Validate a replacement snapshot before discarding the old view.
                var snapshot = Timeline()
                var hasEarlier = false
                if high > 0 {
                    let page: Paged = try await client.call("history.page",
                        Page(session_id: .main, before_seq: min(high + 1, maxSequence), limit: 30))
                    guard epoch == generation else { return }
                    try checkPage(page, before: min(high + 1, maxSequence))
                    for m in page.messages { try snapshot.merge(m, mode: mode) }
                    hasEarlier = page.more
                }
                snapshot.start(at: min(high, maxSequence - 1))
                timeline = snapshot
                more = hasEarlier
                sessionCreated = session.created_at
                for m in snapshot.rows {
                    if m.origin == .REACTIVE && m.cause_id == local.pending?.id { finish() }
                    acknowledge(m)
                }
            }
            try await catchUp(epoch)
            guard epoch == generation else { return }
            syncing = false
            connection = result.state == .READY ? .online : .limited
            if let pending = local.pending {
                do {
                    let op: Operation = try await client.call("operation.get", Lookup(operation_id: pending.id))
                    if epoch == generation { observe(op) }
                } catch let failure as Failure where failure.code == .NOT_FOUND {
                    if epoch == generation {
                        if pending.accepted {
                            throw Fault.OUTCOME_UNKNOWN
                        }
                        await submit(pending)
                    }
                }
            }
            if epoch == generation { backoff = 0 }
        } catch { if epoch == generation { offline("同步未完成，请重新连接。") } }
    }
    private func catchUp(_ epoch: Int) async throws {
        var high: Int?
        var after = timeline.cursor
        repeat {
            let page: Synced = try await client.call("history.sync",
                Sync(session_id: .main, after_seq: after, limit: 30, through_seq: high))
            guard epoch == generation, page.through_seq >= after,
                  high == nil || high == page.through_seq, page.messages.count <= 30,
                  page.more == (page.next_after_seq < page.through_seq),
                  page.next_after_seq <= page.through_seq, !page.more || !page.messages.isEmpty
            else { throw Fault.INVALID_REQUEST }
            high = page.through_seq
            for m in page.messages {
                guard m.seq == after + 1 else { throw Fault.INVALID_REQUEST }
                try merge(m)
                after = m.seq
            }
            guard after == page.next_after_seq else { throw Fault.INVALID_REQUEST }
            if !page.more { break }
        } while true
        for m in buffered { try merge(m) }
        buffered.removeAll()
        if timeline.inGap { throw Fault.INVALID_REQUEST }
    }
    private func checkPage(_ page: Paged, before: Int) throws {
        guard page.messages.count <= 30, page.more == (before - page.messages.count > 1),
              before == 1 || !page.messages.isEmpty else { throw Fault.INVALID_REQUEST }
        for (i, m) in page.messages.reversed().enumerated() where m.seq != before - 1 - i {
            throw Fault.INVALID_REQUEST
        }
    }
    func older() async {
        guard !loading, online, more, let first = timeline.rows.first else { return }
        loading = true
        defer { loading = false }
        do {
            let page: Paged = try await client.call("history.page", Page(session_id: .main, before_seq: first.seq, limit: 30))
            try checkPage(page, before: first.seq)
            for m in page.messages { try merge(m) }
            more = page.more
        } catch { issue = "更早的消息暂时无法载入。" }
    }
    private func offline(_ reason: String? = nil) {
        generation += 1
        client.close()
        receipts.removeAll()
        connection = .offline
        syncing = false
        buffered = []
        timeline.resetStream(discard: true)
        if let reason { issue = reason }
        guard mode == .DRY_RUN, backoff < 8 else { return }
        let delay = min(8_000, 750 << backoff)
        backoff += 1
        let epoch = generation
        retry?.cancel()
        retry = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(delay)) } catch { return }
            guard let self, self.generation == epoch, self.connection == .offline else { return }
            await self.synchronize()
        }
    }
    func send() async {
        guard canSend else { return }
        let item = unsent ?? Pending(id: UUID(), text: local.draft)
        unsent = nil
        local.pending = item
        issue = nil
        hint = nil
        timeline.resetStream()
        guard persist() else { local.pending = nil; return }
        await submit(item)
    }
    private func submit(_ item: Pending) async {
        let epoch = generation
        do {
            let op: Operation = try await client.call("send", Send(session_id: .main, text: item.text), id: item.id)
            guard epoch == generation else { return }
            guard op.operation_id == item.id else { throw Fault.ID_CONFLICT }
            observe(op)
        } catch let failure as Failure {
            guard epoch == generation else { return }
            if failure.code == .OUTCOME_UNKNOWN {
                offline("发送结果不明，重连后将查询原操作。")
            } else {
                local.pending = nil
                unsent = item
                if local.draft.isEmpty { local.draft = item.text }
                issue = "未能提交，草稿已保留。"
                persist()
            }
        } catch { if epoch == generation { offline("发送状态待确认，重连后将查询原操作。") } }
    }
    private func observe(_ op: Operation) {
        guard let pending = local.pending, pending.id == op.operation_id else { return }
        if local.draft == pending.text && !pending.accepted { local.draft = "" }
        local.pending?.accepted = true
        switch op.state {
        case .ACCEPTED, .GENERATING: active = op
        case .COMMITTED: finish()
        case .FAILED, .UNKNOWN: finish(failed: true)
        }
        persist()
    }
    private func finish(failed: Bool = false) {
        if let pending = local.pending, !pending.accepted, pending.text == local.draft { local.draft = "" }
        active = nil
        local.pending = nil
        timeline.resetStream()
        if failed { issue = "回复中断。你的消息已保存，不会自动重发。" }
        persist()
    }
    private func merge(_ m: Message) throws {
        if try timeline.merge(m, mode: mode) {
            if m.origin == .REACTIVE && m.cause_id == local.pending?.id { finish() }
            acknowledge(m)
        }
    }
    // Bound in-flight receipts independently of sync page size. Missing ACKs
    // never alter the message cursor. Replayed receipts are idempotent.
    private var receipts: [UUID] = []
    private var acknowledging = false
    private func acknowledge(_ m: Message) {
        guard receipts.count < 1024 else { issue = "消息已合并，部分回执未确认。"; return }
        receipts.append(m.id)
        guard !acknowledging else { return }
        acknowledging = true
        Task { [weak self] in
            guard let self else { return }
            defer { self.acknowledging = false }
            while let id = self.receipts.first {
                self.receipts.removeFirst()
                do {
                    let _: Delivery = try await self.client.call("delivery.ack", Ack(message_id: id, channel: .DESKTOP))
                } catch { if self.online { self.issue = "消息已合并，回执未确认。" } }
            }
        }
    }
    private func event(_ bytes: Data?) {
        guard let bytes else { offline(); return }
        do {
            let p = try Packet(bytes, expecting: mode)
            guard p.header.kind == .event else { throw Fault.INVALID_REQUEST }
            switch p.header.type {
            case "message.committed":
                let m = try p.body(Committed.self).message
                if syncing {
                    guard buffered.count < 256 else { throw Fault.INVALID_REQUEST }
                    buffered.append(m)
                } else {
                    try merge(m)
                    if timeline.inGap {
                        Task { [weak self] in
                            guard let self, self.online, self.timeline.inGap, !self.syncing else { return }
                            self.syncing = true
                            let epoch = self.generation
                            do { try await self.catchUp(epoch) }
                            catch { if epoch == self.generation { self.offline("消息序列有缺口，请重新连接。") } }
                            if epoch == self.generation { self.syncing = false }
                        }
                    }
                }
            case "stream.delta":
                let part: Delta = try p.body()
                if let active { timeline.add(part, for: active) }
            case "message.failed":
                let f: Failed = try p.body()
                if f.operation_id == local.pending?.id && (active == nil || active?.reply_id == f.message_id) {
                    finish(failed: true)
                }
            case "proactive.decision":
                let decision: ProactiveDecision = try p.body()
                guard decision.attempt > 0 else { throw Fault.INVALID_REQUEST }
                lastDecision = decision
            case "delivery.status":
                let d: Delivery = try p.body()
                guard parsedUTC(d.updated_at) != nil else { throw Fault.INVALID_REQUEST }
                lastDelivery = d
            default: throw Fault.INVALID_REQUEST
            }
        } catch { offline("收到不符合 v1 的事件，连接已停止。") }
    }
    func apply(_ value: Preferences) async -> String? {
        guard online else { return "请先重新连接。" }
        guard value.valid else { return "请核对数值、时区及 24 小时制免打扰时间。" }
        do {
            let saved: Preferences = try await client.call("preferences.set",
                Update(expected_revision: value.revision, patch: Patch(value)))
            guard saved.valid, saved.revision == value.revision + 1 else { throw Fault.INVALID_REQUEST }
            preferences = saved
            return nil
        } catch let error as Failure where error.code == .STALE_REVISION {
            if let latest: Preferences = try? await client.call("preferences.get", Empty()) {
                preferences = latest
                return "偏好已变更，已载入最新版本。请重新编辑。"
            }
            return "版本冲突，重新连接后再试。"
        } catch { return "保存失败，原设置仍有效。" }
    }
}
