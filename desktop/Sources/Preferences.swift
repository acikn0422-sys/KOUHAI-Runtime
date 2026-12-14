import SwiftUI

struct PreferencesView: View {
    let chat: Conversation
    @Environment(\.dismiss) private var dismiss
    @State private var draft: Preferences
    @State private var issue: String?
    @State private var saving = false
    @State private var tab = 0
    init(chat: Conversation) {
        self.chat = chat
        _draft = State(initialValue: chat.preferences)
    }
    var body: some View {
        VStack(spacing: 14) {
            HStack {
                Text("设置").font(.title2.bold())
                Spacer()
                Text(chat.modeLabel).foregroundStyle(.secondary)
            }
            Picker("设置", selection: $tab) {
                Text("外观").tag(0)
                Text("主动消息").tag(1)
                Text("通知").tag(2)
            }.pickerStyle(.segmented).labelsHidden()
            Form {
                switch tab {
                case 0:
                    Section("外观") {
                        Picker("主题", selection: Binding(get: { chat.local.appearance }, set: { chat.theme($0) })) {
                            Text("跟随系统").tag(Appearance.system)
                            Text("浅色").tag(Appearance.light)
                            Text("深色").tag(Appearance.dark)
                        }.pickerStyle(.segmented)
                    }
                    Text("外观立即生效，退出后仍会保留。").foregroundStyle(.secondary)
                case 1: policy
                default:
                    Section("系统通知") {
                        LabeledContent("通知权限", value: "未申请")
                        LabeledContent("实际投递", value: "未接入")
                        Text("当前只在对话中显示模拟消息。未来由后台 Runtime 的通知适配器申请系统许可并投递。")
                            .foregroundStyle(.secondary)
                        Button("申请通知权限（未启用）") {}.disabled(true)
                    }
                }
            }.formStyle(.grouped)
            HStack {
                if let issue { Text(issue).foregroundStyle(.red).font(.callout) }
                Spacer()
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction)
                if tab == 1 {
                    Button("保存测试偏好") {
                        saving = true
                        Task {
                            issue = await chat.apply(draft)
                            if issue == nil || draft.revision != chat.preferences.revision { draft = chat.preferences }
                            saving = false
                            if issue == nil { dismiss() }
                        }
                    }.disabled(saving || !chat.online).keyboardShortcut(.defaultAction)
                }
            }
        }
        .padding(22).frame(width: 510, height: 490)
    }
    @ViewBuilder private var policy: some View {
        Section("Policy v0.1 · 修订 \(draft.revision)") {
            Toggle("允许主动消息", isOn: $draft.proactive_enabled)
            Toggle("暂停机会与投递", isOn: $draft.paused)
            Text(chat.mode == .MOCK ? "Mock 只保存模拟偏好。" : "Dry-run · 仅 TEST 决策，默认保持静默。真实推理预算 0，真实主动消息关闭。")
                .font(.callout).foregroundStyle(.secondary)
        }
        Section("机会与配额") {
            number("机会检查间隔（分钟）", $draft.opportunity_interval_minutes)
            number("冷却时间（小时）", $draft.cooldown_hours)
            number("每日主动消息上限", $draft.max_proactive_messages_per_day)
            number("每日测试决策预算", $draft.max_proactive_model_calls_per_day)
            Toggle("上下文触发 · Contextual", isOn: $draft.allow_contextual_trigger)
            Toggle("自发触发 · Spontaneous", isOn: $draft.allow_spontaneous_trigger)
        }
        Section("免打扰 · 起止相同表示全天") {
            TextField("开始 HH:mm", text: $draft.quiet_hours.start)
            TextField("结束 HH:mm", text: $draft.quiet_hours.end)
            TextField("时区", text: $draft.timezone)
            Text("使用 system_local 跟随系统，或输入 IANA 名称，如 Asia/Singapore。").foregroundStyle(.secondary)
        }
    }
    private func number(_ label: String, _ value: Binding<Int>) -> some View {
        TextField(label, value: value, format: .number.grouping(.never)).multilineTextAlignment(.trailing)
    }
}
