import SwiftUI
import AppKit

final class MessageEditor: NSTextView {
    var submit: () -> Void = {}
    var committed: () -> Void = {}
    private var composingAtKeyDown = false
    private var shiftAtKeyDown = false

    override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        if string.isEmpty && !hasMarkedText() {
            ("写给小春…" as NSString).draw(at: NSPoint(x: 5, y: 6), withAttributes: [
                .font: NSFont.systemFont(ofSize: 16), .foregroundColor: NSColor.secondaryLabelColor
            ])
        }
    }
    override func didChangeText() {
        super.didChangeText()
        needsDisplay = true
    }
    override func keyDown(with event: NSEvent) {
        composingAtKeyDown = hasMarkedText()
        // currentEvent can still refer to an unrelated mouse or modifier event
        // when AppKit sends a text command outside keyDown.
        shiftAtKeyDown = event.modifierFlags.contains(.shift)
        defer {
            composingAtKeyDown = false
            shiftAtKeyDown = false
        }
        super.keyDown(with: event)
    }
    override func doCommand(by selector: Selector) {
        if selector == #selector(insertNewline(_:)) || selector == #selector(insertLineBreak(_:)) {
            // An IME may clear marked text before redispatching the same key.
            if composingAtKeyDown || hasMarkedText() { return }
            if shiftAtKeyDown || selector == #selector(insertLineBreak(_:)) {
                insertText("\n", replacementRange: selectedRange())
            } else { submit() }
            return
        }
        super.doCommand(by: selector)
    }
    override func unmarkText() {
        let wasMarked = hasMarkedText()
        super.unmarkText()
        if wasMarked { committed() }
    }
}

struct Composer: NSViewRepresentable {
    let chat: Conversation
    let text: String
    @Binding var height: CGFloat

    func makeCoordinator() -> Coordinator { Coordinator(self) }
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.scrollerStyle = .overlay
        let editor = MessageEditor(frame: NSRect(x: 0, y: 0, width: 200, height: 30))
        editor.isRichText = false
        editor.importsGraphics = false
        editor.allowsUndo = true
        editor.drawsBackground = false
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.isAutomaticTextReplacementEnabled = false
        editor.isContinuousSpellCheckingEnabled = false
        editor.font = .systemFont(ofSize: 16)
        editor.textColor = .labelColor
        editor.insertionPointColor = .labelColor
        editor.isVerticallyResizable = true
        editor.isHorizontallyResizable = false
        editor.autoresizingMask = [.width]
        editor.textContainerInset = NSSize(width: 0, height: 6)
        editor.textContainer?.widthTracksTextView = true
        editor.textContainer?.containerSize = NSSize(width: 200, height: CGFloat.greatestFiniteMagnitude)
        editor.setAccessibilityLabel("给小春的消息")
        editor.string = text
        editor.delegate = context.coordinator
        editor.submit = { [weak chat] in Task { await chat?.send() } }
        editor.committed = { [weak editor, weak c = context.coordinator] in
            if let editor { c?.changed(editor) }
        }
        scroll.documentView = editor
        DispatchQueue.main.async { editor.window?.makeFirstResponder(editor) }
        return scroll
    }
    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.owner = self
        guard let editor = scroll.documentView as? MessageEditor else { return }
        if !editor.hasMarkedText(), editor.string != text {
            context.coordinator.updating = true
            defer { context.coordinator.updating = false }
            editor.string = text
            editor.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
        }
        context.coordinator.measure(editor)
    }
    @MainActor final class Coordinator: NSObject, NSTextViewDelegate {
        var owner: Composer
        var updating = false
        init(_ owner: Composer) { self.owner = owner }
        func textDidChange(_ notification: Notification) {
            if let editor = notification.object as? MessageEditor { changed(editor) }
        }
        func changed(_ editor: MessageEditor) {
            guard !updating else { return }
            if !editor.hasMarkedText() { owner.chat.draft(editor.string) }
            measure(editor)
        }
        func measure(_ editor: MessageEditor) {
            guard let layout = editor.layoutManager, let container = editor.textContainer else { return }
            layout.ensureLayout(for: container)
            let size = max(34, min(136, ceil(layout.usedRect(for: container).height) + 15))
            if size != owner.height {
                DispatchQueue.main.async { [weak self] in self?.owner.height = size }
            }
        }
    }
}
