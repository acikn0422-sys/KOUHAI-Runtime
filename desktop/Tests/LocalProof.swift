import AppKit

// Same editor, connection and window as the development app. The only injected
// UI input is synthetic text and a newline command on the actual NSTextView.
@MainActor enum LocalProof {
    static func option(_ key: String) throws -> String {
        let prefix = "--" + key + "="
        guard let arg = CommandLine.arguments.first(where: { $0.hasPrefix(prefix) }) else { throw Fault.INVALID_REQUEST }
        return String(arg.dropFirst(prefix.count))
    }
    static func directory() throws -> PrivateDirectory {
        guard let id = UUID(uuidString: try option("profile")) else { throw Fault.INVALID_REQUEST }
        return try .proof(id)
    }
    static func path() throws -> String {
        guard let id = UUID(uuidString: try option("profile")) else { throw Fault.INVALID_REQUEST }
        return "/private/tmp/kouhai-rt-" + id.uuidString + "/runtime.sock"
    }
    static func run(window: NSWindow, chat: Conversation, directory: PrivateDirectory) async {
        let stage = (try? option("stage")) ?? "missing"
        var log = ["Local Runtime / DRY_RUN / TEST / pid \(getpid()) / NSWindow \(window.windowNumber) / stage \(stage)"]
        func pause(_ ms: Int = 180) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func check(_ ok: Bool, _ label: String) throws {
            log.append((ok ? "PASS " : "FAIL ") + label)
            if !ok { throw Fault.INVALID_REQUEST }
        }
        func until(_ label: String, _ condition: () -> Bool) async throws {
            for _ in 0..<3000 {
                if condition() { try check(true, label); return }
                await pause(35)
            }
            try check(false, label)
        }
        func report(_ name: String) throws {
            let rows = chat.timeline.rows
            let record: [String: Any] = [
                "pid": Int(getpid()), "session": chat.status?.session_id.rawValue ?? "nil",
                "instance": chat.status?.instance_id.uuidString.lowercased() ?? "nil",
                "state": chat.connection.rawValue, "cursor": chat.timeline.cursor,
                "seq": rows.map(\.seq), "ids": rows.map { $0.id.uuidString.lowercased() },
                "origins": rows.map { $0.origin.rawValue }, "modes": rows.map { $0.mode.rawValue },
                "pending": chat.local.pending?.id.uuidString.lowercased() ?? "none"
            ]
            try JSONSerialization.data(withJSONObject: record, options: [.sortedKeys])
                .write(to: directory.file(name + ".json"), options: .atomic)
        }
        func capture(_ name: String) async throws {
            await pause()
            guard window.isVisible, let view = window.contentView?.superview else { throw Fault.STORE_UNAVAILABLE }
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            guard let image = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { throw Fault.STORE_UNAVAILABLE }
            view.cacheDisplay(in: view.bounds, to: image)
            guard let png = image.representation(using: .png, properties: [:]) else { throw Fault.STORE_UNAVAILABLE }
            try png.write(to: directory.file(name + ".png"), options: .withoutOverwriting)
            log.append("\(name) \(window.effectiveAppearance.name.rawValue) / \(chat.connection.rawValue) / cursor \(chat.timeline.cursor) / delta \(chat.timeline.streaming.utf8.count) B")
        }
        func send(_ text: String) async throws {
            await pause()
            guard let editor = window.firstResponder as? MessageEditor else { throw Fault.STORE_UNAVAILABLE }
            editor.insertText(text, replacementRange: NSRange(location: 0, length: (editor.string as NSString).length))
            await pause(60)
            try check(chat.local.draft == text && chat.canSend, "native composer input")
            editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
        }
        func complete(_ count: Int) async throws {
            try await until("committed pair on main") { !chat.busy && chat.timeline.cursor == count }
            let rows = chat.timeline.rows
            try check(rows.count == count && rows[count-2].origin == .USER && rows[count-1].origin == .REACTIVE &&
                      rows[count-1].text.hasPrefix("[TEST]") && rows[count-2].cause_id == rows[count-1].cause_id &&
                      chat.local.draft.isEmpty, "authoritative USER / REACTIVE TEST, matching cause, no draft")
        }
        var success = false
        do {
            try await until("v1 connected, main, DRY_RUN") {
                chat.online && chat.mode == .DRY_RUN && chat.status?.session_id == .main
            }
            let start = chat.timeline.cursor
            try report(stage + "-start")
            switch stage {
            case "E":
                try check(start == 0, "isolated main")
                for (i, text) in ["C++", "刚才这个语言，先讨论它的编译器。", "它怎样处理上面的例子？"].enumerated() {
                    try await send(text)
                    try await complete(2 * i + 2)
                }
                try await capture("E-context")
            case "setup":
                var p = chat.preferences
                try check(!p.proactive_enabled && p.max_proactive_model_calls_per_day == 0, "defaults disabled and zero")
                p.proactive_enabled = true
                p.max_proactive_model_calls_per_day = 4
                p.timezone = "Asia/Singapore"
                let error = await chat.apply(p)
                try check(error == nil && chat.preferences.revision == 1 && chat.preferences.proactive_enabled && chat.preferences.max_proactive_model_calls_per_day == 4, "save and read effective Dry-run settings")
                try check(start == 0, "no user conversation")
            case "G", "L":
                let rows = chat.timeline.rows
                try check(start == 1 && rows.count == 1 && rows[0].origin == .PROACTIVE &&
                          rows[0].text.hasPrefix("[PROACTIVE TEST]"), "one scheduled TEST on reopen")
                try await capture(stage + "-reopened")
                if stage == "G" {
                    try await send("收到这条测试消息了。")
                    try await complete(3)
                    try await capture("G-continued")
                }
            case "J":
                try await until("decision in flight") { FileManager.default.fileExists(atPath: directory.url.appendingPathComponent("deciding").path) }
                try await send("先处理这个普通测试回合。")
                try await complete(2)
                try await until("final policy completed") { FileManager.default.fileExists(atPath: directory.url.appendingPathComponent("done").path) }
                try check(chat.timeline.rows.map(\.origin) == [.USER, .REACTIVE], "stale proposal not shown")
                try await capture("J-priority")
            case "K":
                try await until("decision in flight") { FileManager.default.fileExists(atPath: directory.url.appendingPathComponent("deciding").path) }
                var p = chat.preferences
                p.proactive_enabled = false
                let error = await chat.apply(p)
                try check(error == nil && !chat.preferences.proactive_enabled, "user revocation confirmed")
            case "online":
                try await until("scheduled live TEST event") { chat.timeline.cursor == 1 }
                try check(start == 0 && chat.timeline.rows.first?.origin == .PROACTIVE, "one push while subscribed")
                try await capture("online-test")
            case "A":
                chat.theme(.light)
                try check(start == 0 && chat.timeline.rows.isEmpty, "empty isolated main")
                try await send("你好，小春。\n这是独立运行测试。")
                try await until("transient delta with USER only") { !chat.timeline.streaming.isEmpty && chat.timeline.cursor == 1 }
                try await capture("A-delta")
                try await complete(2)
                try await capture("A-light")
            case "A2":
                try check(start == 2 && chat.timeline.rows.first?.text == "你好，小春。\n这是独立运行测试。", "desktop relaunch, original content")
                try await capture("A-restored")
            case "B":
                let samples = chat.timeline.rows.filter { $0.origin == .PROACTIVE }
                try check(start == 3 && samples.count == 1 && samples[0].text.hasPrefix("[PROACTIVE TEST]") &&
                          samples[0].mode == .DRY_RUN, "offline PROACTIVE TEST once")
                chat.theme(.dark)
                try await capture("B-offline-delivery")
                try await send("收到，继续在这个会话里测试。")
                try await complete(5)
                try await capture("B-continued")
            case "C":
                let prior = chat.status?.instance_id
                let rows = chat.timeline.rows
                try await until("server stopped, offline") { chat.connection == .offline }
                chat.draft("本地草稿")
                await chat.send()
                try check(start == 5 && chat.timeline.rows == rows && !chat.busy && chat.local.draft == "本地草稿",
                          "offline draft preserved, no false success")
                try await capture("C-offline")
                try report("C-disconnected")
                try await until("automatic reconnect, new instance") { chat.online && chat.status?.instance_id != prior }
                try check(chat.timeline.rows == rows && chat.local.draft == "本地草稿", "same messages / local draft after restart")
                try report("C-reconnected")
                chat.theme(.system)
                try await send("重启后，继续测试。")
                try await complete(7)
                try await capture("C-system")
            case "D":
                try await send("提交与广播之间的中断测试。")
                try await until("EOF before success, pending ID retained") { !chat.online && chat.local.pending != nil }
                try check(start == 7 && chat.timeline.cursor == 7, "no pre-crash broadcast")
                try report("D-disconnected")
                try await until("recovered one USER, not busy") { chat.online && chat.timeline.cursor == 8 && !chat.busy }
                try check(chat.timeline.rows.count == 8 && chat.timeline.rows.last?.origin == .USER &&
                          chat.issue?.contains("中断") == true && chat.timeline.streaming.isEmpty, "interrupted status, no invented reply")
                try await capture("D-recovered")
            case "live":
                try await until("live PROACTIVE TEST without a send") { chat.timeline.cursor == 11 }
                try check(start == 10 && chat.timeline.rows.last?.origin == .PROACTIVE &&
                          chat.timeline.rows.last?.text.hasPrefix("[PROACTIVE TEST]") == true,
                          "connected fixture received once on main")
                try await capture("live")
            case "timeout":
                try await until("test suspension ready") { FileManager.default.fileExists(atPath: directory.url.appendingPathComponent("suspended").path) }
                try await send("超时后重连，沿用原操作。")
                try await until("timeout retains unsent text + ID") { !chat.online && chat.local.pending != nil && !chat.local.draft.isEmpty }
                try report("timeout-disconnected")
                try await complete(10)
            default: throw Fault.INVALID_REQUEST
            }
            await pause(350)
            try check(Set(chat.timeline.rows.map(\.id)).count == chat.timeline.rows.count &&
                      chat.timeline.rows.enumerated().allSatisfy { $0.element.seq == $0.offset + 1 && $0.element.mode == .DRY_RUN },
                      "contiguous and unique, no Mock rows")
            try report(stage + "-end")
            success = true
        } catch { log.append("FAIL \(error) connection=\(chat.connection) cursor=\(chat.timeline.cursor)") }
        let summary = log.joined(separator: "\n") + "\n"
        try? Data(summary.utf8).write(to: directory.url.appendingPathComponent(stage + ".log"))
        print(summary)
        if !success { exit(1) }
        NSApp.terminate(nil)
    }
}
