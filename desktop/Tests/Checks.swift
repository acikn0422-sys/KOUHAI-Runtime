import Foundation
import Darwin

@main @MainActor enum Checks {
    static var count = 0
    static func check(_ value: Bool, _ label: String) {
        guard value else { fatalError("FAIL " + label) }
        count += 1
        print("PASS \(count) \(label)")
    }
    static func reject(_ label: String, _ body: () throws -> Void) {
        do { try body(); fatalError("accepted " + label) }
        catch { check(true, "reject " + label) }
    }
    static func main() async throws {
        umask(0o077)
        print("MVP-001 MOCK / isolated fixtures / no provider, OS delivery or service")
        try framing()
        try await wire()
        try await flow()
        try await history()
        try await recovery()
        let path = try PrivateDirectory.fixture()
        let file = try path.file("anchor")
        try Data("test".utf8).write(to: file)
        let linked = path.url.appendingPathComponent("desktop-v1.json")
        check(link(file.path, linked.path) == 0, "hardlink fixture")
        reject("hardlinked state") { _ = try UIStore(directory: path).read() }
        check(symlink(file.path, path.url.appendingPathComponent("runtime-v1.sqlite").path) == 0, "symlink fixture")
        reject("redirected SQLite") { _ = try MockRuntime(path) }
        print("TOTAL \(count) PASS")
    }
    static func framing() throws {
        let payload = Send(session_id: .main, text: "测试换行\n第二行 🌱")
        let id = UUID(uuidString: "10000000-0000-4000-8000-000000000001")!
        let line = try Frame(kind: .request, type: "send", id: id, mode: .MOCK, body: payload).bytes()
        var codec = NDJSON()
        let a = try codec.feed(line.prefix(7))
        let b = try codec.feed(line.dropFirst(7) + line)
        check(a.isEmpty && b == [line, line], "partial frame, two lines, embedded LF")
        let frame = try Packet(b[0], expecting: .MOCK)
        let value: Send = try frame.body()
        check(value.text == payload.text && frame.header.id == id, "v1 example round trip")
        reject("cross-mode") { _ = try Packet(line, expecting: .REAL) }
        reject("large line") { _ = try codec.feed(Data(repeating: 65, count: frameLimit)) }
        reject("invalid UTF-8") { _ = try Packet(Data([0xff,10]), expecting: .MOCK) }
        let raw = String(decoding: line, as: UTF8.self)
        for (name, token) in [("extra key", #""x":1,"#), ("escaped duplicate", #""\u0076":1,"#),
                              ("null", #""bad":null,"#)] {
            reject(name) {
                let other = Data(("{" + token + raw.dropFirst()).utf8)
                _ = try Packet(other, expecting: .MOCK).body(Send.self)
            }
        }
        reject("unknown version") {
            _ = try Packet(Data(raw.replacingOccurrences(of: "\"v\":1", with: "\"v\":2").utf8), expecting: .MOCK)
        }
        check(validText(String(repeating: "a", count: 65536)) &&
              !validText(String(repeating: "🌱", count: 16385)) && !validText("\t \n　"), "UTF-8 and whitespace bounds")
        let op = Operation(operation_id: id, state: .GENERATING, user_message_id: UUID(), reply_id: UUID())
        var t = Timeline()
        for i in [0, 0, 1] { t.add(Delta(operation_id: id, message_id: op.reply_id, part: i, text: "a"), for: op) }
        check(t.streaming == "aa" && t.cursor == 0, "duplicate delta ignored, cursor independent")
        for i in [3, 2, 0] { t.add(Delta(operation_id: id, message_id: op.reply_id, part: i, text: "a"), for: op) }
        check(t.streaming.isEmpty, "missing delta discards stream")
    }
    static func wire() async throws {
        var n = 0
        let client = try MockRuntime(.fixture(), automatic: false, now: { Date(timeIntervalSince1970: 1800000000) }, uuid: {
            n += 1
            return UUID(uuidString: String(format: "00000000-0000-4000-8000-%012d", n))!
        })
        try await client.open()
        do {
            let _: Session = try await client.call("session.get", Empty())
            fatalError("handshake bypass")
        } catch let error as Failure { check(error.code == .INVALID_REQUEST, "status first") }
        let status: Status = try await client.call("status.get", Empty())
        check(status.can_stream && status.state == .READY && status.notification_permission == .UNDETERMINED, "status mock")
        let id = UUID(), send = Send(session_id: .main, text: "你好")
        let op: Operation = try await client.call("send", send, id: id)
        let copy: Operation = try await client.call("send", send, id: id)
        check(op.reply_id == copy.reply_id && op.user_message_id == copy.user_message_id, "same ID and payload")
        do {
            let _: Operation = try await client.call("send", Send(session_id: .main, text: "different"), id: id)
            fatalError("ID conflict")
        } catch let e as Failure { check(e.code == .ID_CONFLICT, "same id different text") }
        let first: Synced = try await client.call("history.sync", Sync(session_id: .main, after_seq: 0, limit: 1))
        check(first.through_seq == 1 && first.messages[0].origin == .USER, "USER persisted before generation")
        for _ in 0..<8 { try client.step() }
        let done: Operation = try await client.call("send", send, id: id)
        check(done.state == .COMMITTED && done.reply_id == op.reply_id, "idempotent after commit")
        let ack = Ack(message_id: op.reply_id, channel: .DESKTOP)
        let receipt: Delivery = try await client.call("delivery.ack", ack)
        let other: Delivery = try await client.call("delivery.ack", ack)
        check(receipt.state == .ACKED && other.updated_at == receipt.updated_at, "desktop ACK stable")
        let p: Preferences = try await client.call("preferences.get", Empty())
        check(!p.proactive_enabled && p.opportunity_interval_minutes == 60 && p.cooldown_hours == 4 &&
              p.max_proactive_messages_per_day == 2 && p.quiet_hours.start == "23:00" && p.quiet_hours.end == "08:00" &&
              p.timezone == "system_local" && p.allow_contextual_trigger && p.allow_spontaneous_trigger &&
              !p.paused && p.max_proactive_model_calls_per_day == 0, "Policy v0.1")
        var patch = Patch(p)
        patch.opportunity_interval_minutes = 0
        do {
            let _: Preferences = try await client.call("preferences.set", Update(expected_revision: 0, patch: patch))
            fatalError("invalid patch accepted")
        } catch let f as Failure { check(f.code == .INVALID_REQUEST, "invalid patch") }
        patch.opportunity_interval_minutes = 30
        let u = Update(expected_revision: 0, patch: patch)
        let updated: Preferences = try await client.call("preferences.set", u)
        check(updated.revision == 1 && updated.opportunity_interval_minutes == 30, "atomic revision")
        do {
            let _: Preferences = try await client.call("preferences.set", u)
            fatalError("stale update")
        } catch let e as Failure { check(e.code == .STALE_REVISION, "revision conflict") }
    }
    static func flow() async throws {
        let profile = try PrivateDirectory.fixture()
        let store = UIStore(directory: profile)
        let client = try MockRuntime(profile, automatic: false)
        let chat = try Conversation(client, store: store)
        await chat.connect()
        check(chat.online && chat.timeline.cursor == 0, "empty main")
        chat.draft(" \n")
        await chat.send()
        check(!chat.busy && chat.timeline.rows.isEmpty, "blank blocked")
        let text = "你好\nおはよう 🌸"
        chat.draft(text)
        try client.drive(.failSend)
        await chat.send()
        check(chat.canRetry && chat.local.draft == text && chat.timeline.cursor == 0, "failed send retains draft")
        await chat.send()
        let pending = try store.read().pending!
        check(chat.timeline.rows.first?.text == text && chat.busy && chat.local.draft.isEmpty, "multiline retry committed once")
        try client.step()
        check(!chat.timeline.streaming.isEmpty && chat.timeline.cursor == 1, "live delta")
        try client.drive(.disconnect)
        check(!chat.online && chat.timeline.streaming.isEmpty && chat.local.pending?.id == pending.id, "offline retains operation ID")
        for _ in 0..<8 { try client.step() }
        check(chat.timeline.cursor == 1, "no events while offline")
        await chat.connect()
        check(chat.online && chat.timeline.cursor == 2 && !chat.busy &&
              chat.timeline.rows.last?.cause_id == pending.id, "reconnected from contiguous cursor")
        try client.drive(.proactive)
        try client.drive(.duplicate)
        check(chat.timeline.rows.count == 3 && chat.timeline.rows.last?.origin == .PROACTIVE &&
              chat.lastDecision?.decision == .SEND, "proactive same timeline, duplicate ignored")
        try client.drive(.reverse)
        check(chat.timeline.rows.map(\.seq) == [1,2,3,4,5] && chat.timeline.cursor == 5, "reversed events sorted")
        try client.drive(.failStream)
        chat.draft("hello")
        await chat.send()
        for _ in 0..<4 { try client.step() }
        check(chat.timeline.rows.last?.origin == .USER && !chat.busy && chat.timeline.streaming.isEmpty &&
              chat.issue != nil, "failed stream removed, USER retained")
        chat.theme(.dark)
        chat.draft("独立草稿…")
        var p = chat.preferences
        p.cooldown_hours = 5
        let problem = await chat.apply(p)
        check(problem == nil, "preferences saved")
        let restarted = try Conversation(MockRuntime(profile, automatic: false), store: store)
        await restarted.connect()
        check(restarted.timeline.rows == chat.timeline.rows && restarted.preferences.cooldown_hours == 5 &&
              restarted.local.appearance == .dark && restarted.local.draft == chat.local.draft, "store reopened, IDs and preferences retained")
        check(restarted.status?.instance_id != chat.status?.instance_id, "new runtime instance")
    }
    static func history() async throws {
        let profile = try PrivateDirectory.fixture()
        let service = try MockRuntime(profile, automatic: false)
        for _ in 0..<17 { try service.drive(.reverse) }
        let chat = try Conversation(service, store: UIStore(directory: profile))
        await chat.connect()
        check(chat.more && chat.timeline.cursor == 34 && chat.timeline.rows.first?.seq == 5, "latest page")
        await chat.older()
        check(!chat.more && chat.timeline.rows.map(\.seq) == Array(1...34), "strict before_seq older page")
        let a: Synced = try await service.call("history.sync", Sync(session_id: .main, after_seq: 30, limit: 2))
        try service.drive(.proactive)
        let b: Synced = try await service.call("history.sync", Sync(session_id: .main, after_seq: a.next_after_seq,
                                                                 limit: 2, through_seq: a.through_seq))
        check(a.more && !b.more && b.next_after_seq == 34 && chat.timeline.cursor == 35, "fixed watermark and later subscription")
        let empty: Synced = try await service.call("history.sync", Sync(session_id: .main, after_seq: 35, limit: 1))
        check(empty.next_after_seq == 35 && empty.messages.isEmpty, "empty sync preserves cursor")
        for _ in 0..<17 {
            let _: Operation = try await service.call("send", Send(session_id: .main, text: String(repeating: "x", count: 65536)))
        }
        let large: Synced = try await service.call("history.sync", Sync(session_id: .main, after_seq: 35, limit: 100))
        check(large.more && large.messages.count < 16 && !large.messages.isEmpty, "frame budget shortens page")
    }
    static func recovery() async throws {
        let dir = try PrivateDirectory.fixture()
        let ui = UIStore(directory: dir)
        let id = UUID()
        let item = Pending(id: id, text: "未决")
        try ui.save(DesktopState(draft: item.text, pending: item))
        do {
            let runtime = try MockRuntime(dir, automatic: false)
            let chat = try Conversation(runtime, store: ui)
            await chat.connect()
            check(chat.timeline.rows.first?.cause_id == id && chat.busy, "NOT_FOUND replays original send ID")
            chat.draft(item.text)
            try runtime.step()
            try runtime.drive(.disconnect)
        }
        let runtime = try MockRuntime(dir, automatic: false)
        let chat = try Conversation(runtime, store: ui)
        await chat.connect()
        let op: Operation = try await runtime.call("operation.get", Lookup(operation_id: id))
        check(op.state == .FAILED && !chat.busy && chat.timeline.cursor == 1, "interrupted job not duplicated")
        check(chat.local.draft == item.text, "new identical draft retained after process restart")
        var p = chat.preferences
        p.timezone = "Asia/Singapore"
        p.quiet_hours = QuietHours(start: "00:00", end: "00:00")
        let _: Preferences = try await runtime.call("preferences.set", Update(expected_revision: 0, patch: Patch(p)))
        let conflict = await chat.apply(chat.preferences)
        check(conflict != nil && chat.preferences.revision == 1 && chat.preferences.timezone == p.timezone,
              "view model reloads latest after a conflict")
        p.quiet_hours.end = "24:00"
        check(!p.valid, "invalid quiet hours")
        try runtime.drive(.disconnect)
        try runtime.drive(.reverse)
        check(chat.timeline.cursor == 1, "offline inject invisible until sync")
        await chat.connect()
        check(chat.timeline.cursor == 3 && chat.timeline.rows.last?.origin == .PROACTIVE, "offline proactive recovered")
    }
}
