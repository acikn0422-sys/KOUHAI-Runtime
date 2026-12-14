import AppKit
import SwiftUI

@main @MainActor
final class DesktopApplication: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private var mainWindow: NSWindow?
    private var chat: Conversation?
    private var drive: ((Fixture) throws -> Void)?
    static func main() {
        umask(0o077)
        let application = NSApplication.shared
        let delegate = DesktopApplication()
        application.setActivationPolicy(.regular)
        application.delegate = delegate
        withExtendedLifetime(delegate) { application.run() }
    }
    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let runtime: any RuntimeClient
            #if PROOF
            let directory = try Proof.directory()
            let mock = try MockRuntime(directory)
            runtime = mock
            drive = mock.drive
            #elseif LOCAL_PROOF
            let directory = try LocalProof.directory()
            runtime = LocalRuntime(path: try LocalProof.path())
            #else
            let mockMode = CommandLine.arguments.contains("--mock")
            let directory = try PrivateDirectory.desktop(local: !mockMode)
            if mockMode {
                let mock = try MockRuntime(directory)
                runtime = mock
                drive = mock.drive
            } else {
                runtime = LocalRuntime(path: NSHomeDirectory() + "/Library/Application Support/KOUHAI Runtime Dev-B/runtime.sock")
            }
            #endif
            let chat = try Conversation(runtime, store: UIStore(directory: directory))
            self.chat = chat
            configureMenu()
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1000, height: 700),
                styleMask: [.titled, .closable, .resizable, .miniaturizable, .fullSizeContentView],
                backing: .buffered, defer: false)
            window.title = "KOUHAI Desktop · " + chat.modeLabel
            window.titleVisibility = .hidden
            window.titlebarAppearsTransparent = true
            window.titlebarSeparatorStyle = .none
            window.isReleasedWhenClosed = false
            window.isRestorable = false
            window.backgroundColor = .windowBackgroundColor
            let host = NSHostingView(rootView: Desktop(chat: chat))
            host.sizingOptions = []
            window.contentView = host
            window.minSize = NSSize(width: 680, height: 480)
            if let frame = chat.local.frame { window.setFrame(from: frame) }
            else { window.center() }
            window.delegate = self
            mainWindow = window
            showWindow()
            Task {
                await chat.connect()
                #if PROOF
                await Proof.run(window: window, chat: chat, runtime: mock, directory: directory)
                #elseif LOCAL_PROOF
                await LocalProof.run(window: window, chat: chat, directory: directory)
                #endif
            }
        } catch {
            #if PROOF || LOCAL_PROOF
            fputs("Proof initialization failed\n", stderr)
            exit(1)
            #else
            let alert = NSAlert()
            alert.messageText = "无法打开桌面端开发目录"
            alert.informativeText = "请检查目录权限、文件链接和本机存储。没有使用其他数据库。"
            alert.runModal()
            NSApp.terminate(nil)
            #endif
        }
    }
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        showWindow()
        return true
    }
    func windowDidEndLiveResize(_ notification: Notification) { saveFrame() }
    func windowDidMove(_ notification: Notification) { saveFrame() }
    func windowWillClose(_ notification: Notification) { saveFrame() }
    func applicationWillTerminate(_ notification: Notification) { saveFrame() }
    private func saveFrame() {
        if let w = mainWindow, !w.styleMask.contains(.fullScreen) { chat?.frame(w.frameDescriptor) }
    }
    @objc private func showWindow() {
        mainWindow?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
    @objc private func settings() { showWindow(); chat?.settings = true }
    @objc private func sidebar() { chat?.toggleSidebar() }
    @objc private func fixture(_ sender: NSMenuItem) {
        guard let chat, let action = Fixture(rawValue: sender.title) else { return }
        if action == .reconnect {
            Task { await chat.connect() }
            return
        }
        do {
            try drive?(action)
            if action == .failStream { chat.hint = "模拟中断已开启，将作用于当前或下一条回复。" }
            if action == .failSend { chat.hint = "下一次发送将模拟提交失败。" }
        } catch { chat.issue = "模拟事件未能写入。" }
    }
    private func configureMenu() {
        let bar = NSMenu()
        func menu(_ title: String) -> NSMenu {
            let item = NSMenuItem()
            let menu = NSMenu(title: title)
            item.submenu = menu
            bar.addItem(item)
            return menu
        }
        let app = menu("KOUHAI Desktop")
        app.addItem(withTitle: "设置…", action: #selector(settings), keyEquivalent: ",").target = self
        app.addItem(.separator())
        app.addItem(withTitle: "隐藏 KOUHAI Desktop", action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        app.addItem(withTitle: "退出 KOUHAI Desktop", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let edit = menu("编辑")
        for (title, action, key) in [("撤销","undo:","z"),("重做","redo:","Z"),("剪切","cut:","x"),
                                      ("复制","copy:","c"),("粘贴","paste:","v"),("全选","selectAll:","a")] {
            edit.addItem(withTitle: title, action: Selector(action), keyEquivalent: key)
        }
        let view = menu("显示")
        let toggle = view.addItem(withTitle: "切换侧边栏", action: #selector(sidebar), keyEquivalent: "s")
        toggle.keyEquivalentModifierMask = [.command, .control]
        toggle.target = self
        if drive != nil {
            let dev = menu("开发 · Mock")
            for action in Fixture.allCases {
                let item = dev.addItem(withTitle: action.rawValue, action: #selector(fixture(_:)), keyEquivalent: "")
                item.target = self
            }
        }
        let window = menu("窗口")
        window.addItem(withTitle: "主会话", action: #selector(showWindow), keyEquivalent: "1").target = self
        window.addItem(withTitle: "最小化", action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        window.addItem(withTitle: "缩放", action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")
        window.addItem(withTitle: "关闭", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        NSApp.windowsMenu = window
        NSApp.mainMenu = bar
    }
}
