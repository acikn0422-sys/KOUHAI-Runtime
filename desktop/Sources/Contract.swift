import Foundation

// The property names here are the v1 wire names. No client-only fields on the wire.
let maxSequence = 9_007_199_254_740_991
let frameLimit = 1_048_576
func utc(_ date: Date) -> String { date.ISO8601Format() }
func parsedUTC(_ value: String) -> Date? {
    guard value.hasSuffix("Z") else { return nil }
    return (try? Date(value, strategy: .iso8601)) ??
        (try? Date(value, strategy: .iso8601.time(includingFractionalSeconds: true)))
}
func validText(_ s: String) -> Bool {
    s.utf8.count <= 65536 && !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
}
enum Mode: String, Codable { case MOCK, DRY_RUN, REAL }
enum Kind: String, Codable { case request, ok, error, event }
enum SessionID: String, Codable { case main }
enum Permission: String, Codable { case UNDETERMINED, DENIED, AUTHORIZED, LIMITED }
enum Origin: String, Codable { case USER, REACTIVE, PROACTIVE }
enum Trigger: String, Codable { case CONTEXTUAL, SPONTANEOUS }
enum Decision: String, Codable { case SEND, DEFER, SILENT }
enum OpState: String, Codable { case ACCEPTED, GENERATING, COMMITTED, FAILED, UNKNOWN }
enum Channel: String, Codable { case DESKTOP, NOTIFICATION }
enum DeliveryState: String, Codable {
    case PENDING, ACKED, OS_ACCEPTED, OBSERVED, DENIED, FAILED, UNKNOWN, SKIPPED
}
enum Fault: String, Codable, Error {
    case UNSUPPORTED_VERSION, INVALID_REQUEST, ID_CONFLICT, NOT_FOUND, STALE_REVISION
    case PERMISSION_DENIED, BUDGET_EXHAUSTED, STORE_UNAVAILABLE, MODEL_FAILED, OUTCOME_UNKNOWN
}
struct Failure: Codable, Error { let code: Fault; let retryable: Bool }
struct Empty: Codable {}
struct Status: Codable {
    enum State: String, Codable { case READY, LIMITED }
    enum Service: String, Codable { case RUNNING, APPROVAL_REQUIRED }
    let state: State
    let instance_id: UUID
    let session_id: SessionID
    let can_stream: Bool
    let notification_permission: Permission
    let service_state: Service
    let preferences_revision: Int
}
struct Session: Codable { let session_id: SessionID; let created_at: String; let last_seq: Int }
struct Message: Codable, Identifiable, Equatable {
    let message_id: UUID
    let session_id: SessionID
    let seq: Int
    let created_at: String
    let origin: Origin
    let text: String
    let mode: Mode
    let cause_id: UUID
    var id: UUID { message_id }
}
struct Send: Codable { let session_id: SessionID; let text: String }
struct Lookup: Codable { let operation_id: UUID }
struct Operation: Codable {
    let operation_id: UUID
    var state: OpState
    let user_message_id: UUID
    let reply_id: UUID
    var code: String?
}
struct Delta: Codable { let operation_id, message_id: UUID; let part: Int; let text: String }
struct Committed: Codable { let message: Message }
struct Failed: Codable {
    enum Outcome: String, Codable { case FAILED, UNKNOWN }
    let operation_id, message_id: UUID
    let code: String
    let outcome: Outcome
}
struct ProactiveDecision: Codable {
    let opportunity_id: UUID
    let trigger: Trigger
    let attempt: Int
    let decision: Decision
    let policy_result, reason_code: String
}
struct Delivery: Codable {
    let message_id: UUID
    let channel: Channel
    let state: DeliveryState
    let updated_at: String
    var code: String?
}
struct Ack: Codable { let message_id: UUID; let channel: Channel }
struct GrantState: Codable { let notification_permission: Permission }
struct Sync: Codable {
    let session_id: SessionID
    let after_seq, limit: Int
    var through_seq: Int?
}
struct Synced: Codable {
    let messages: [Message]
    let through_seq, next_after_seq: Int
    let more: Bool
}
struct Page: Codable { let session_id: SessionID; let before_seq, limit: Int }
struct Paged: Codable { let messages: [Message]; let more: Bool }
struct QuietHours: Codable, Equatable {
    var start = "23:00", end = "08:00"
    var valid: Bool {
        [start, end].allSatisfy {
            $0.utf8.count == 5 && $0.range(of: #"^([01][0-9]|2[0-3]):[0-5][0-9]$"#,
                                            options: .regularExpression) != nil
        }
    }
}
struct Preferences: Codable, Equatable {
    var revision = 0
    var proactive_enabled = false
    var opportunity_interval_minutes = 60
    var cooldown_hours = 4
    var max_proactive_messages_per_day = 2
    var quiet_hours = QuietHours()
    var timezone = "system_local"
    var allow_contextual_trigger = true
    var allow_spontaneous_trigger = true
    var paused = false
    var max_proactive_model_calls_per_day = 0

    var valid: Bool {
        opportunity_interval_minutes > 0 && quiet_hours.valid &&
        (timezone == "system_local" || TimeZone.knownTimeZoneIdentifiers.contains(timezone) || timezone == "UTC") &&
        [revision, opportunity_interval_minutes, cooldown_hours, max_proactive_messages_per_day,
         max_proactive_model_calls_per_day].allSatisfy { (0...maxSequence).contains($0) }
    }
}
struct Patch: Codable {
    var proactive_enabled: Bool?
    var opportunity_interval_minutes, cooldown_hours, max_proactive_messages_per_day: Int?
    var quiet_hours: QuietHours?
    var timezone: String?
    var allow_contextual_trigger, allow_spontaneous_trigger, paused: Bool?
    var max_proactive_model_calls_per_day: Int?

    init(_ p: Preferences) {
        proactive_enabled = p.proactive_enabled
        opportunity_interval_minutes = p.opportunity_interval_minutes
        cooldown_hours = p.cooldown_hours
        max_proactive_messages_per_day = p.max_proactive_messages_per_day
        quiet_hours = p.quiet_hours
        timezone = p.timezone
        allow_contextual_trigger = p.allow_contextual_trigger
        allow_spontaneous_trigger = p.allow_spontaneous_trigger
        paused = p.paused
        max_proactive_model_calls_per_day = p.max_proactive_model_calls_per_day
    }

    func applying(to p: Preferences) throws -> Preferences {
        let result = Preferences(revision: p.revision + 1,
            proactive_enabled: proactive_enabled ?? p.proactive_enabled,
            opportunity_interval_minutes: opportunity_interval_minutes ?? p.opportunity_interval_minutes,
            cooldown_hours: cooldown_hours ?? p.cooldown_hours,
            max_proactive_messages_per_day: max_proactive_messages_per_day ?? p.max_proactive_messages_per_day,
            quiet_hours: quiet_hours ?? p.quiet_hours, timezone: timezone ?? p.timezone,
            allow_contextual_trigger: allow_contextual_trigger ?? p.allow_contextual_trigger,
            allow_spontaneous_trigger: allow_spontaneous_trigger ?? p.allow_spontaneous_trigger,
            paused: paused ?? p.paused,
            max_proactive_model_calls_per_day: max_proactive_model_calls_per_day ?? p.max_proactive_model_calls_per_day)
        guard result.valid else { throw Fault.INVALID_REQUEST }
        return result
    }
}
struct Update: Codable { let expected_revision: Int; let patch: Patch }

struct Frame<Body: Codable>: Codable {
    var v = 1
    let kind: Kind
    let type: String
    var id = UUID()
    let mode: Mode
    let body: Body
    func bytes() throws -> Data {
        var result = try JSONEncoder().encode(self)
        guard result.count < frameLimit else { throw Fault.INVALID_REQUEST }
        result.append(10)
        return result
    }
}

struct NDJSON {
    private var partial = Data()
    mutating func feed(_ input: Data) throws -> [Data] {
        var lines: [Data] = []
        for byte in input {
            guard partial.count < frameLimit - 1 || byte == 10 else { throw Fault.INVALID_REQUEST }
            partial.append(byte)
            if byte == 10 {
                lines.append(partial)
                partial = Data()
            }
        }
        return lines
    }
}

// JSONDecoder alone silently accepts repeated keys. Inspect raw key tokens, including
// escaped spellings, before allowing any request to modify state.
struct Packet {
    struct Header: Decodable {
        let v: Int, kind: Kind, type: String, id: UUID, mode: Mode
    }
    let header: Header
    private let data: Data
    init(_ bytes: Data, expecting mode: Mode) throws {
        guard bytes.count <= frameLimit, bytes.last == 10, !bytes.dropLast().contains(10),
              String(data: bytes, encoding: .utf8) != nil else { throw Fault.INVALID_REQUEST }
        try Self.checkKeys(bytes)
        guard let h = try? JSONDecoder().decode(Header.self, from: bytes) else { throw Fault.INVALID_REQUEST }
        guard h.v == 1 else { throw Fault.UNSUPPORTED_VERSION }
        guard h.mode == mode else { throw Fault.PERMISSION_DENIED }
        data = bytes
        header = h
    }
    private static func checkKeys(_ data: Data) throws {
        let bytes = Array(data)
        var stack: [Set<String>] = []
        var i = 0
        while i < bytes.count {
            switch bytes[i] {
            case 123, 91:
                guard stack.count < 32 else { throw Fault.INVALID_REQUEST }
                stack.append([])
            case 125, 93:
                guard stack.popLast() != nil else { throw Fault.INVALID_REQUEST }
            case 34:
                let start = i
                i += 1
                while i < bytes.count && bytes[i] != 34 {
                    i += bytes[i] == 92 ? 2 : 1
                }
                guard i < bytes.count else { throw Fault.INVALID_REQUEST }
                var next = i + 1
                while next < bytes.count && [9, 13, 32].contains(bytes[next]) { next += 1 }
                if next < bytes.count && bytes[next] == 58 {
                    guard !stack.isEmpty, let key = try? JSONDecoder().decode(String.self, from: Data(bytes[start...i])),
                          stack[stack.count - 1].insert(key).inserted else { throw Fault.INVALID_REQUEST }
                }
            case 44:
                var j = i + 1
                while j < bytes.count && [9, 13, 32].contains(bytes[j]) { j += 1 }
                if j < bytes.count && (bytes[j] == 125 || bytes[j] == 93) { throw Fault.INVALID_REQUEST }
            default: break
            }
            i += 1
        }
        guard stack.isEmpty else { throw Fault.INVALID_REQUEST }
    }
    func body<T: Codable>(_ type: T.Type = T.self) throws -> T {
        guard let f = try? JSONDecoder().decode(Frame<T>.self, from: data),
              let raw = try? JSONSerialization.jsonObject(with: data) as? NSDictionary,
              // Limit the received frame, not a local re-encoding (Swift may escape every slash).
              let typed = try? JSONSerialization.jsonObject(with: JSONEncoder().encode(f)) as? NSDictionary,
              Self.matches(raw, typed) else { throw Fault.INVALID_REQUEST }
        return f.body
    }
    // Exact shape also rejects null optionals, surplus fields and out-of-range integers.
    private static func matches(_ raw: Any, _ typed: Any) -> Bool {
        if let a = raw as? NSDictionary, let b = typed as? NSDictionary {
            return a.count == b.count && a.allKeys.allSatisfy { k in
                guard let x = a[k], let y = b[k] else { return false }
                return matches(x, y)
            }
        }
        if let a = raw as? [Any], let b = typed as? [Any] {
            return a.count == b.count && zip(a, b).allSatisfy { matches($0, $1) }
        }
        if let a = raw as? String, let b = typed as? String {
            if let id = UUID(uuidString: a), id == UUID(uuidString: b) { return true }
            return a == b
        }
        guard let a = raw as? NSNumber, let b = typed as? NSNumber,
              CFGetTypeID(a) == CFGetTypeID(b) else { return false }
        return a == b && a.doubleValue >= 0 && a.doubleValue <= Double(maxSequence)
    }
}
