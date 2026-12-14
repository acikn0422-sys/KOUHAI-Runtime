import Foundation
import Darwin

// Supplemental parser and view-model checks. No successful Local connection is simulated.
@main @MainActor enum ClientChecks {
    static var count = 0
    static func check(_ condition: Bool, _ label: String) {
        precondition(condition, label)
        count += 1
        print("PASS \(count) \(label)")
    }
    static func main() async throws {
        umask(0o077)
        let mockDir = try PrivateDirectory.fixture()
        let localDir = try PrivateDirectory.fixture()
        let mock = try MockRuntime(mockDir, automatic: false)
        let first = try Conversation(mock, store: UIStore(directory: mockDir))
        await first.connect()
        try mock.drive(.proactive)
        first.draft("仅保留在模拟草稿中")
        let rows = first.timeline.rows
        let unknown = try Frame(kind: .event, type: "unsupported", mode: .MOCK, body: Empty()).bytes()
        mock.receive?(unknown)
        check(first.connection == .offline && first.timeline.rows == rows, "unknown event disconnects, no cursor loss")
        await first.connect()
        check(first.online && first.timeline.rows == rows, "unknown event recovery without duplication")
        let missing = localDir.url.appendingPathComponent("missing.sock").path
        let second = try Conversation(LocalRuntime(path: missing), store: UIStore(directory: localDir))
        await second.connect()
        check(second.mode == .DRY_RUN && !second.online && second.status == nil &&
              second.timeline.rows.isEmpty && second.local.draft.isEmpty, "missing socket stays Local, no Mock data")
        second.draft("本机测试草稿")
        await second.send()
        let ui = try UIStore(directory: localDir).read()
        check(ui.pending == nil && ui.draft == "本机测试草稿" && first.local.draft != ui.draft,
              "separate persisted drafts, no offline success")
        let resumed = try Conversation(MockRuntime(mockDir, automatic: false), store: UIStore(directory: mockDir))
        await resumed.connect()
        check(resumed.timeline.rows == rows && resumed.local.draft == first.local.draft, "switch back preserves Mock")
        var timeline = Timeline()
        let now = utc(Date()), cause = UUID()
        func row(_ seq: Int) -> Message {
            Message(message_id: UUID(), session_id: .main, seq: seq, created_at: now, origin: .USER,
                    text: String(repeating: "/", count: 65536), mode: .DRY_RUN, cause_id: UUID())
        }
        let items = (1...10).map(row)
        try timeline.merge(items[1], mode: .DRY_RUN)
        check(timeline.cursor == 0 && timeline.inGap, "out of order cannot advance cursor")
        try timeline.merge(items[0], mode: .DRY_RUN)
        try timeline.merge(items[1], mode: .DRY_RUN)
        check(timeline.cursor == 2 && timeline.rows.count == 2, "reordered and duplicate commits converge")
        do {
            try timeline.merge(row(1), mode: .DRY_RUN)
            fatalError("conflicting seq")
        } catch {
            check(timeline.cursor == 2 && timeline.rows.count == 2, "invalid merge leaves cursor untouched")
        }
        // Swift escapes slashes by default. A valid Rust page may be larger after re-encoding.
        let encoder = JSONEncoder()
        encoder.outputFormatting = .withoutEscapingSlashes
        var bytes = try encoder.encode(Frame(kind: .ok, type: "history.page", id: cause, mode: .DRY_RUN,
                                             body: Paged(messages: items, more: false)))
        bytes.append(10)
        let page: Paged = try Packet(bytes, expecting: .DRY_RUN).body()
        check(page.messages == items, "frame limit applies to incoming bytes")
        print("CLIENT TOTAL \(count) PASS")
    }
}
