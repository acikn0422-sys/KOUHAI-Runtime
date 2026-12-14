import SwiftUI
import AppKit

struct Palette {
    let dark: Bool
    init(_ scheme: ColorScheme) { dark = scheme == .dark }
    private func pair(_ light: UInt32, _ night: UInt32) -> Color {
        let n = dark ? night : light
        return Color(red: Double(n >> 16) / 255, green: Double((n >> 8) & 255) / 255, blue: Double(n & 255) / 255)
    }
    var paper: Color { pair(0xfaf9f6, 0x1d2429) }
    var rail: Color { pair(0xecf0eb, 0x222d31) }
    var field: Color { pair(0xffffff, 0x29353b) }
    var subtle: Color { pair(0x586b62, 0xaebfbf) }
    var line: Color { pair(0xced8d1, 0x45565a) }
    var wash: Color { pair(0xdce9df, 0x334e4c) }
    var accent: Color { pair(0x35644f, 0xa5d3be) }
    var error: Color { pair(0x9c4038, 0xffb4a8) }
}

struct Avatar: View {
    var size: CGFloat = 36
    var body: some View {
        Image(systemName: "person.crop.circle.fill").resizable().symbolRenderingMode(.hierarchical)
            .frame(width: size, height: size).accessibilityLabel("中性占位头像")
    }
}

struct Desktop: View {
    @Bindable var chat: Conversation
    @Environment(\.colorScheme) private var scheme
    @State private var height: CGFloat = 34
    private var p: Palette { Palette(scheme) }
    private var narrow: Bool { chat.local.collapsed }

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(p.line.opacity(0.7)).frame(width: 1)
            VStack(spacing: 0) {
                header
                Rectangle().fill(p.line.opacity(0.65)).frame(height: 1)
                if chat.connection == .offline {
                    HStack {
                        Text("连接已断开，仍可阅读历史和编辑草稿。")
                        Button("重新连接") { Task { await chat.connect() } }
                    }.padding(.vertical, 8).frame(maxWidth: .infinity).background(p.rail)
                }
                Messages(chat: chat, p: p)
                composer
            }.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .buttonStyle(.plain)
        .background(p.paper).tint(p.accent)
        .ignoresSafeArea()
        .sheet(isPresented: $chat.settings) { PreferencesView(chat: chat).buttonStyle(.automatic) }
        .onChange(of: chat.local.appearance, initial: true) { _, value in
            switch value {
            case .system: NSApp.appearance = nil
            case .light: NSApp.appearance = NSAppearance(named: .aqua)
            case .dark: NSApp.appearance = NSAppearance(named: .darkAqua)
            }
        }
    }

    private var sidebar: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 9) {
                Image(systemName: "leaf").font(.system(size: 18, weight: .medium))
                    .frame(width: 30, height: 30).foregroundStyle(p.accent)
                if !narrow { Text("KOUHAI").font(.system(size: 14, weight: .semibold)).tracking(2.1) }
            }.padding(.horizontal, 7).padding(.top, 43).padding(.bottom, 27)
                .gesture(WindowDragGesture())
            entry("对话", icon: "bubble.left", selected: true) { chat.jump += 1 }
            entry("记忆", icon: "books.vertical", inactive: true) {}
            entry("日记", icon: "book.closed", inactive: true) {}
            Spacer()
            if !narrow {
                VStack(alignment: .leading, spacing: 8) {
                    Text("朝倉 小春").font(.system(size: 14, weight: .medium))
                    HStack(spacing: 6) {
                        dot
                        Text(chat.connection.rawValue).font(.system(size: 12)).foregroundStyle(p.subtle)
                    }
                }.padding(.horizontal, 12).padding(.bottom, 12)
                Divider().padding(.horizontal, 9).padding(.bottom, 7)
            }
            entry("设置", icon: "gearshape") { chat.settings = true }
        }
        .padding(.horizontal, 12).padding(.bottom, 18)
        .frame(width: narrow ? 88 : 196).frame(maxHeight: .infinity)
        .background(p.rail)
    }
    private func entry(_ title: String, icon: String, selected: Bool = false,
                       inactive: Bool = false, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 9) {
                if narrow { Spacer(minLength: 0) }
                Image(systemName: icon).font(.system(size: 16)).frame(width: 21)
                if !narrow {
                    Text(title).font(.system(size: 14, weight: selected ? .semibold : .regular))
                    Spacer()
                    if inactive { Text("未启用").font(.system(size: 11)) }
                } else { Spacer(minLength: 0) }
            }
            .foregroundStyle(selected ? p.accent : inactive ? p.subtle : .primary)
            .padding(.horizontal, 12).frame(height: 39).frame(maxWidth: .infinity)
            .background(selected ? p.accent.opacity(0.12) : .clear, in: RoundedRectangle(cornerRadius: 9))
            .contentShape(Rectangle())
        }.disabled(inactive).help(inactive ? "\(title) · 未启用" : title)
            .accessibilityLabel(inactive ? "\(title) · 未启用" : title)
    }
    private var dot: some View {
        Circle().fill(chat.online ? p.accent : chat.connection == .offline ? p.error : p.subtle)
            .frame(width: 7, height: 7)
    }
    private var header: some View {
        HStack(spacing: 12) {
            Button { chat.toggleSidebar() } label: {
                Image(systemName: "sidebar.left").font(.system(size: 17))
                    .foregroundStyle(p.subtle).frame(width: 30, height: 36).contentShape(Rectangle())
            }.help("切换侧边栏  ⌃⌘S").accessibilityLabel("切换侧边栏")
            Avatar().foregroundStyle(p.accent)
            VStack(alignment: .leading, spacing: 3) {
                Text("小春").font(.system(size: 17, weight: .semibold))
                HStack(spacing: 6) {
                    dot
                    Text(chat.busy && chat.online ? "测试回复中…" : "Runtime \(chat.connection.rawValue)")
                        .font(.system(size: 12)).foregroundStyle(p.subtle)
                }
            }
            Spacer()
            Text(chat.modeLabel)
                .font(.system(size: 11, weight: .medium)).tracking(0.6).foregroundStyle(p.accent)
                .padding(.horizontal, 10).padding(.vertical, 5)
                .background(p.wash, in: Capsule())
                .help("本机测试环境，无真实模型调用和系统通知")
        }
        .padding(.leading, 16).padding(.trailing, 25).frame(height: 74)
        .background(p.paper.gesture(WindowDragGesture()))
    }
    private var composer: some View {
        VStack(spacing: 9) {
            if let text = chat.issue ?? chat.hint {
                HStack {
                    Text(text).foregroundStyle(chat.issue == nil ? p.subtle : p.error)
                    Spacer()
                    if chat.canRetry { Button("重试") { Task { await chat.send() } }.foregroundStyle(p.accent) }
                    Button { chat.issue = nil; chat.hint = nil } label: {
                        Image(systemName: "xmark").padding(4)
                    }.help("关闭提示")
                }.font(.system(size: 13))
            }
            HStack(alignment: .bottom, spacing: 10) {
                Composer(chat: chat, text: chat.local.draft, height: $height).frame(height: height)
                Button { Task { await chat.send() } } label: {
                    Image(systemName: "arrow.up").font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(chat.canSend ? p.paper : p.subtle)
                        .frame(width: 34, height: 34).background(chat.canSend ? p.accent : p.wash, in: Circle())
                }.disabled(!chat.canSend).accessibilityLabel("发送").help("发送  ↩")
            }
            .padding(10).padding(.leading, 3)
            .background(p.field, in: RoundedRectangle(cornerRadius: 17))
            .overlay(RoundedRectangle(cornerRadius: 17).stroke(p.line))
            HStack {
                if chat.local.draft.utf8.count > 65536 { Text("消息超过 64 KiB").foregroundStyle(p.error) }
                else if chat.busy { Text(chat.active == nil ? "正在确认提交…" : "已提交 · 等待测试回复") }
                else { Text("真实模型未启用") }
                Spacer()
                Text("↩ 发送     ⇧↩ 换行")
            }.font(.system(size: 11)).foregroundStyle(p.subtle).padding(.horizontal, 4)
        }
        .frame(maxWidth: 720).padding(.horizontal, 28).padding(.top, 9).padding(.bottom, 17)
    }
}

private struct Viewport: Equatable {
    let visible: CGRect
    let height: CGFloat
    var atEnd: Bool { height - visible.maxY < 36 }
}

struct Messages: View {
    let chat: Conversation
    let p: Palette
    @State private var following = true
    @State private var fresh = false
    @State private var interacting = false
    @State private var nearBottom = true
    @State private var initial = true
    private let end = "end"
    private var rows: [Message] { chat.timeline.rows }
    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(spacing: 13) {
                    if chat.more {
                        Button(chat.loading ? "载入中…" : "载入更早的消息") { earlier(proxy) }
                            .foregroundStyle(p.accent).disabled(chat.loading).padding(.top, 8)
                    }
                    ForEach(Array(rows.enumerated()), id: \.element.id) { index, message in
                        VStack(spacing: 14) {
                            if index == 0 || day(message) != day(rows[index - 1]) {
                                Text(day(message)).font(.system(size: 12, weight: .medium))
                                    .foregroundStyle(p.subtle).padding(.vertical, 4)
                            }
                            bubble(message.text, origin: message.origin, date: parsedUTC(message.created_at), mode: message.mode)
                        }.id(message.id)
                    }
                    if !chat.timeline.streaming.isEmpty {
                        bubble(chat.timeline.streaming, origin: .REACTIVE, date: nil, mode: chat.mode)
                    }
                    Color.clear.frame(height: 1).id(end)
                }
                .frame(maxWidth: 720).padding(.horizontal, 28).padding(.top, 20)
                .frame(maxWidth: .infinity)
            }
            .defaultScrollAnchor(.bottom, for: .initialOffset)
            .defaultScrollAnchor(.top, for: .alignment)
            .onScrollGeometryChange(for: Viewport.self) { g in
                Viewport(visible: g.visibleRect, height: g.contentSize.height)
            } action: { old, next in
                nearBottom = next.atEnd
                // A new message changes the document height. Only movement in
                // an unchanged viewport, or an ongoing gesture, changes intent.
                let moved = old.visible.size == next.visible.size && old.height == next.height &&
                    abs(old.visible.minY - next.visible.minY) > 0.5
                if interacting || moved {
                    following = nearBottom
                    if nearBottom { fresh = false }
                    if next.visible.minY < 15 && !nearBottom { earlier(proxy) }
                }
                #if PROOF
                chat.observedOffset = next.visible.minY
                #endif
            }
            #if PROOF
            .onChange(of: chat.readTarget) { _, id in
                if let id { proxy.scrollTo(id, anchor: .top) }
            }
            #endif
            .onScrollPhaseChange { _, phase in
                interacting = phase == .interacting || phase == .decelerating || phase == .tracking
                if phase == .idle {
                    following = nearBottom
                    if following { fresh = false }
                }
            }
            .onChange(of: chat.timeline.newest) { _, _ in
                if following || initial { initial = false; bottom(proxy) }
                else { fresh = true }
            }
            .onChange(of: chat.timeline.streaming) { _, _ in if following { bottom(proxy) } }
            .onChange(of: chat.jump) { _, _ in bottom(proxy) }
            .overlay(alignment: .bottom) {
                if !following && !nearBottom {
                    Button { bottom(proxy) } label: {
                        Label(fresh ? "有新消息" : "回到最新", systemImage: "arrow.down")
                            .font(.system(size: 12, weight: .medium)).foregroundStyle(p.accent)
                            .padding(.horizontal, 12).padding(.vertical, 7)
                            .background(p.field, in: Capsule()).overlay(Capsule().stroke(p.line))
                    }.padding(.bottom, 5)
                }
            }
            .overlay {
                if rows.isEmpty && chat.online {
                    VStack(spacing: 12) {
                        Avatar(size: 54).foregroundStyle(p.accent)
                        Text("朝倉 小春").font(.system(size: 19, weight: .medium))
                        Text("从这里开始，消息会保存在这台 Mac 上。")
                            .foregroundStyle(p.subtle).font(.system(size: 13))
                    }.allowsHitTesting(false)
                }
            }
            .onAppear { if following { bottom(proxy) } }
        }
    }
    private func bottom(_ proxy: ScrollViewProxy) {
        following = true
        fresh = false
        DispatchQueue.main.async { if following { proxy.scrollTo(end, anchor: .bottom) } }
    }
    private func earlier(_ proxy: ScrollViewProxy) {
        guard chat.more, !chat.loading, let id = rows.first?.id else { return }
        following = false
        Task {
            await chat.older()
            if !following, rows.first?.id != id { proxy.scrollTo(id, anchor: .top) }
        }
    }
    private func day(_ m: Message) -> String {
        guard let date = parsedUTC(m.created_at) else { return "" }
        if Calendar.current.isDateInToday(date) { return "今天" }
        if Calendar.current.isDateInYesterday(date) { return "昨天" }
        return date.formatted(.dateTime.year().month().day().locale(Locale(identifier: "zh_CN")))
    }
    private func bubble(_ content: String, origin: Origin, date: Date?, mode: Mode) -> some View {
        let mine = origin == .USER
        let byline = mine ? "我" : (origin == .PROACTIVE ? "小春 · 主动" : "小春")
        let detail = mode == .DRY_RUN ? "TEST" : mode.rawValue
        let label = mode == .MOCK ? "" : "   ·   " + detail
        let source = origin.rawValue + " · " + mode.rawValue + (mode == .DRY_RUN ? " · Test Provider" : "")
        let time = date.map {
            String(format: "%02d:%02d", Calendar.current.component(.hour, from: $0),
                   Calendar.current.component(.minute, from: $0))
        } ?? "正在输入…"
        let shape = UnevenRoundedRectangle(topLeadingRadius: mine ? 15 : 4, bottomLeadingRadius: 15,
                                           bottomTrailingRadius: 15, topTrailingRadius: mine ? 4 : 15)
        return HStack(alignment: .top, spacing: 10) {
            if mine { Spacer(minLength: 45) }
            else { Avatar(size: 30).foregroundStyle(p.accent).padding(.top, 1) }
            VStack(alignment: mine ? .trailing : .leading, spacing: 4) {
                Text("\(byline)   ·   \(time)\(label)").help(source)
                    .font(.system(size: 11.5)).foregroundStyle(p.subtle)
                Text(verbatim: content).font(.system(size: 16)).lineSpacing(5)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 15).padding(.vertical, 11)
                    .background(mine ? p.wash : p.field.opacity(0.48), in: shape)
                    .overlay(shape.stroke(mine ? .clear : p.line, lineWidth: 1))
                    .contextMenu {
                        Text(source)
                        Divider()
                        Button("复制消息") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(content, forType: .string)
                        }
                    }
            }
            if !mine { Spacer(minLength: 44) }
        }.frame(maxWidth: .infinity)
    }
}
