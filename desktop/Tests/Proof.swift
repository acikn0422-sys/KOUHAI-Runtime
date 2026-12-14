import AppKit

// In-process integration test for a separate bundle and isolated, synthetic profile.
// Captures the displayed NSWindow, never builds a second tree for screenshots.
@MainActor enum Proof {
    static func directory() throws -> PrivateDirectory {
        guard let arg = CommandLine.arguments.first(where: { $0.hasPrefix("--profile=") }),
              let id = UUID(uuidString: String(arg.dropFirst(10))) else { throw Fault.INVALID_REQUEST }
        return try .proof(id)
    }
    static func run(window: NSWindow, chat: Conversation, runtime: MockRuntime, directory: PrivateDirectory) async {
        var log = ["MOCK only / pid \(ProcessInfo.processInfo.processIdentifier) / NSWindow \(window.windowNumber)"]
        func wait(_ ms: Int = 430) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func check(_ success: Bool, _ label: String) {
            log.append((success ? "PASS " : "FAIL ") + label)
        }
        func capture(_ name: String) async throws {
            await wait()
            guard window.isVisible, let view = window.contentView?.superview else { throw Fault.STORE_UNAVAILABLE }
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            guard let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { throw Fault.STORE_UNAVAILABLE }
            view.cacheDisplay(in: view.bounds, to: bitmap)
            guard let png = bitmap.representation(using: .png, properties: [:]) else { throw Fault.STORE_UNAVAILABLE }
            try png.write(to: directory.file(name + ".png"), options: .withoutOverwriting)
            log.append("\(name) \(Int(window.frame.width))x\(Int(window.frame.height)) pt / \(chat.local.appearance.rawValue) \(window.effectiveAppearance.name.rawValue) / \(chat.connection.rawValue) / cursor \(chat.timeline.cursor) / draft \(chat.local.draft.utf8.count) B / delta \(chat.timeline.streaming.utf8.count) B / revision \(chat.preferences.revision)")
        }
        let resume = CommandLine.arguments.contains("--resume")
        let first = "午后下了一场雨。\n现在安静下来了。☔️"
        let draft = "明天还想和你说说…"
        do {
            check(chat.online, "status / session / history")
            if resume {
                check(chat.timeline.rows.count == 6 && chat.timeline.rows.first?.text == first &&
                    chat.timeline.rows[4].origin == .PROACTIVE && chat.timeline.rows.last?.origin == .USER,
                    "process restart / history including failed turn")
                check(chat.local.draft == draft && chat.local.appearance == .light &&
                    chat.preferences.cooldown_hours == 6 && chat.preferences.revision == 1, "draft + appearance + policy")
                check(chat.local.collapsed && abs(window.frame.width - 820) < 2, "frame and sidebar restored")
                try await capture("restart")
                chat.toggleSidebar()
                chat.draft(String(repeating: "雨后的窗沿。ゆっくり 🌱 " + String(repeating: "W", count: 68) + "\n", count: 15))
                await chat.send()
                await wait(2300)
                try await capture("long-text")
                check(chat.timeline.cursor == 8 && !chat.busy, "long text + committed")
                check(chat.local.draft.isEmpty && (try? UIStore(directory: directory).read().draft) == "",
                      "no residual draft after multiline send")
                let bottom = chat.observedOffset
                chat.readTarget = chat.timeline.rows[1].id
                try await capture("reading")
                let reading = chat.observedOffset
                try runtime.drive(.proactive)
                try await capture("unread")
                check(bottom > reading + 80 && abs(chat.observedOffset - reading) < 2 &&
                    chat.timeline.cursor == 9, "old viewport retained on new event")
                log.append("Scroll offset pt \(bottom) -> \(reading) -> \(chat.observedOffset)")
                chat.jump += 1
                await wait()
                check(chat.observedOffset > reading + 80, "return to latest")
                if let editor = window.firstResponder as? MessageEditor {
                    // Synthetic NSTextInputClient commands. No keyboard input source is selected.
                    let end = NSRange(location: NSNotFound, length: 0)
                    for sample in ["拼音", "かな"] {
                        editor.setMarkedText(sample, selectedRange: NSRange(location: 2, length: 0), replacementRange: end)
                        let marked = editor.hasMarkedText()
                        editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
                        await wait(120)
                        check(marked && !chat.busy && chat.timeline.cursor == 9, "marked text suppresses send / " + sample)
                        editor.unmarkText()
                        editor.doCommand(by: #selector(NSResponder.insertLineBreak(_:)))
                    }
                    await wait()
                    check(chat.local.draft == "拼音\nかな\n", "native line-break command")
                    editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
                    await wait(250)
                    check(chat.busy && chat.timeline.cursor == 10, "native newline command routes to send")
                    await wait(2000)
                } else { log.append("PENDING editor focus") }
            } else {
                chat.theme(.light)
                chat.draft(first)
                await chat.send()
                await wait(410)
                try await capture("stream")
                check(!chat.timeline.streaming.isEmpty && chat.timeline.cursor == 1, "temporary delta only")
                await wait(1600)
                chat.draft("嗯，窗外还有一点点声音。")
                try runtime.drive(.failSend)
                await chat.send()
                check(chat.canRetry && chat.timeline.cursor == 2, "draft retained after rejected send")
                await chat.send()
                await wait(350)
                try runtime.drive(.disconnect)
                try await capture("offline")
                await wait(1500)
                check(chat.timeline.cursor == 3 && !chat.online, "commit missed during disconnect")
                await chat.connect()
                check(chat.timeline.cursor == 4 && !chat.busy, "reconnect fills missed commit")
                try await capture("light")
                chat.theme(.dark)
                try await capture("dark")
                chat.theme(.system)
                try await capture("system")
                check(NSApp.appearance == nil, "follow system clears app override")
                chat.theme(.light)
                try runtime.drive(.proactive)
                try runtime.drive(.duplicate)
                try await capture("proactive")
                check(chat.timeline.rows.count == 5 && chat.timeline.rows.last?.origin == .PROACTIVE, "one proactive after replay")
                chat.settings = true
                await wait(650)
                check(window.attachedSheet != nil, "native settings sheet")
                chat.settings = false
                await wait()
                try runtime.drive(.failStream)
                chat.draft("おはよう、また明日。🌙")
                await chat.send()
                await wait(1400)
                check(!chat.busy && chat.issue != nil && chat.timeline.streaming.isEmpty &&
                    chat.timeline.rows.count == 6, "stream failure retains USER")
                try await capture("failure")
                var changed = chat.preferences
                changed.cooldown_hours = 6
                let problem = await chat.apply(changed)
                check(problem == nil, "policy revision")
                chat.draft(draft)
                chat.toggleSidebar()
                window.setContentSize(NSSize(width: 820, height: 570))
                try await capture("compact")
                window.close()
                await wait()
                window.makeKeyAndOrderFront(nil)
                try await capture("reopen")
                check(window.isVisible && chat.timeline.cursor == 6, "window close and reopen")
            }
        } catch { log.append("FAIL native capture or session \(error)") }
        let file = resume ? "restart.log" : "session.log"
        try? Data((log.joined(separator: "\n") + "\n").utf8).write(to: directory.url.appendingPathComponent(file))
        if log.contains(where: { $0.hasPrefix("FAIL ") }) { exit(1) }
        NSApp.terminate(nil)
    }
}
