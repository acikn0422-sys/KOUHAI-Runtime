import Foundation
import SQLite3
import Darwin

// Fixed roots, no path from defaults, environment or an IPC peer.
struct PrivateDirectory {
    let url: URL
    static func desktop(local: Bool = false) throws -> Self {
        let support = URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
            .appendingPathComponent("Library/Application Support", isDirectory: true)
        return try Self(parent: support, name: local ? "KOUHAI Desktop Local Dev-B" : "KOUHAI Desktop Mock")
    }
    #if PROOF || LOCAL_PROOF
    static func proof(_ id: UUID) throws -> Self {
        try Self(parent: URL(fileURLWithPath: "/private/tmp", isDirectory: true),
                 name: "kouhai-proof-" + id.uuidString)
    }
    #endif
    static func fixture() throws -> Self {
        try Self(parent: URL(fileURLWithPath: "/private/tmp", isDirectory: true),
                 name: "kouhai-mock-" + UUID().uuidString)
    }
    // URL.resolvingSymlinksInPath may shorten /private/tmp to /tmp on macOS.
    // Compare the filesystem canonical spelling without Foundation alias rewriting.
    private static func canonical(_ path: String) -> Bool {
        guard let actual = realpath(path, nil) else { return false }
        defer { free(actual) }
        return String(cString: actual) == path
    }
    private init(parent: URL, name: String) throws {
        guard Self.canonical(parent.path) else { throw Fault.STORE_UNAVAILABLE }
        url = parent.appendingPathComponent(name, isDirectory: true)
        guard mkdir(url.path, 0o700) == 0 || errno == EEXIST else { throw Fault.STORE_UNAVAILABLE }
        try verify()
    }
    func verify() throws {
        var s = stat()
        guard Self.canonical(url.path), lstat(url.path, &s) == 0,
              (s.st_mode & S_IFMT) == S_IFDIR, s.st_uid == getuid(), s.st_mode & 0o077 == 0
        else { throw Fault.STORE_UNAVAILABLE }
    }
    func file(_ name: String) throws -> URL {
        try verify()
        guard !name.contains("/"), !name.hasPrefix(".") else { throw Fault.STORE_UNAVAILABLE }
        let item = url.appendingPathComponent(name)
        var s = stat()
        if lstat(item.path, &s) == 0 {
            guard (s.st_mode & S_IFMT) == S_IFREG, s.st_uid == getuid(), s.st_nlink == 1,
                  s.st_mode & 0o077 == 0 else { throw Fault.STORE_UNAVAILABLE }
        } else if errno != ENOENT { throw Fault.STORE_UNAVAILABLE }
        return item
    }
}

enum Appearance: String, Codable, CaseIterable { case system, light, dark }
struct Pending: Codable {
    let id: UUID
    let text: String
    var accepted = false
}
struct DesktopState: Codable {
    var appearance = Appearance.system
    var collapsed = false
    var draft = ""
    var pending: Pending?
    var frame: String?
}
struct UIStore {
    let directory: PrivateDirectory
    func read() throws -> DesktopState {
        let file = try directory.file("desktop-v1.json")
        var s = stat()
        if lstat(file.path, &s) != 0 && errno == ENOENT { return DesktopState() }
        return try JSONDecoder().decode(DesktopState.self, from: Data(contentsOf: file))
    }
    func save(_ value: DesktopState) throws {
        let file = try directory.file("desktop-v1.json")
        try JSONEncoder().encode(value).write(to: file, options: .atomic)
        guard chmod(file.path, 0o600) == 0 else { throw Fault.STORE_UNAVAILABLE }
    }
}

// Owned solely by the in-process runtime. Small JSON payloads keep all message
// columns on the same Codable schema as the transport. SQL keys enforce identity.
final class MockStore {
    private var db: OpaquePointer?
    private let directory: PrivateDirectory
    private let name = "runtime-v1.sqlite"
    init(_ directory: PrivateDirectory, created: String) throws {
        self.directory = directory
        let path = try directory.file(name).path
        try checkFiles()
        guard sqlite3_open_v2(path, &db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOFOLLOW, nil) == SQLITE_OK,
              chmod(path, 0o600) == 0 else { throw Fault.STORE_UNAVAILABLE }
        try run("PRAGMA journal_mode=DELETE")
        try run("PRAGMA temp_store=MEMORY")
        try transaction {
            try run("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value BLOB NOT NULL)")
            try run("""
              CREATE TABLE IF NOT EXISTS messages(
                seq INTEGER PRIMARY KEY CHECK(seq BETWEEN 1 AND 9007199254740991),
                id TEXT UNIQUE NOT NULL, origin TEXT NOT NULL, cause TEXT NOT NULL,
                value BLOB NOT NULL, UNIQUE(origin,cause))
              """)
            try run("CREATE TABLE IF NOT EXISTS operations (id TEXT PRIMARY KEY, value BLOB NOT NULL)")
            try run("CREATE TABLE IF NOT EXISTS delivery (id TEXT, channel TEXT, value BLOB NOT NULL, PRIMARY KEY(id,channel))")
            try run("CREATE TABLE IF NOT EXISTS opportunities (id TEXT, attempt INTEGER, trigger_key TEXT UNIQUE, PRIMARY KEY(id,attempt))")
            try run("INSERT OR IGNORE INTO meta VALUES('created',?)", [try encode(created)])
            try run("INSERT OR IGNORE INTO meta VALUES('preferences',?)", [try encode(Preferences())])
            // A terminated Mock task cannot finish. No external attempt is possible.
            let ops: [Operation] = try read("SELECT value FROM operations")
            for var op in ops where [.GENERATING, .ACCEPTED].contains(op.state) {
                op.state = .FAILED
                op.code = "MOCK_INTERRUPTED"
                try save(op)
            }
        }
    }
    deinit { sqlite3_close(db) }
    private func checkFiles() throws {
        for suffix in ["", "-journal", "-wal", "-shm"] { _ = try directory.file(name + suffix) }
    }
    func transaction<T>(_ work: () throws -> T) throws -> T {
        try checkFiles()
        try run("BEGIN IMMEDIATE")
        do {
            let result = try work()
            try run("COMMIT")
            return result
        } catch {
            _ = try? run("ROLLBACK")
            throw error
        }
    }
    private func encode<T: Encodable>(_ value: T) throws -> String {
        String(decoding: try JSONEncoder().encode(value), as: UTF8.self)
    }
    @discardableResult
    private func run(_ sql: String, _ args: [String] = []) throws -> [Data] {
        var statement: OpaquePointer?
        guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK else { throw Fault.STORE_UNAVAILABLE }
        defer { sqlite3_finalize(statement) }
        for (i, arg) in args.enumerated() {
            guard sqlite3_bind_text(statement, Int32(i + 1), arg, -1, unsafeBitCast(-1, to: sqlite3_destructor_type.self)) == SQLITE_OK
            else { throw Fault.STORE_UNAVAILABLE }
        }
        var rows: [Data] = []
        while true {
            switch sqlite3_step(statement) {
            case SQLITE_DONE: return rows
            case SQLITE_ROW:
                guard let p = sqlite3_column_text(statement, 0) else { throw Fault.STORE_UNAVAILABLE }
                rows.append(Data(bytes: p, count: Int(sqlite3_column_bytes(statement, 0))))
            default: throw Fault.STORE_UNAVAILABLE
            }
        }
    }
    private func read<T: Decodable>(_ sql: String, _ args: [String] = []) throws -> [T] {
        try run(sql, args).map { try JSONDecoder().decode(T.self, from: $0) }
    }
    private func one<T: Decodable>(_ sql: String, _ args: [String] = []) throws -> T {
        guard let value: T = try read(sql, args).first else { throw Fault.NOT_FOUND }
        return value
    }
    func last() throws -> Int { try one("SELECT COALESCE(MAX(seq),0) FROM messages") }
    func session() throws -> Session {
        try Session(session_id: .main, created_at: one("SELECT value FROM meta WHERE key='created'"), last_seq: last())
    }
    func preferences() throws -> Preferences { try one("SELECT value FROM meta WHERE key='preferences'") }
    func update(_ change: Update) throws -> Preferences {
        try transaction {
            let current = try preferences()
            guard current.revision == change.expected_revision else { throw Fault.STALE_REVISION }
            let next = try change.patch.applying(to: current)
            try run("UPDATE meta SET value=? WHERE key='preferences'", [try encode(next)])
            return next
        }
    }
    func append(_ origin: Origin, _ text: String, cause: UUID, id: UUID, at: String) throws -> Message {
        guard validText(text) else { throw Fault.INVALID_REQUEST }
        let m = try Message(message_id: id, session_id: .main, seq: last() + 1, created_at: at,
                            origin: origin, text: text, mode: .MOCK, cause_id: cause)
        try run("INSERT INTO messages VALUES(?,?,?,?,?)",
                [String(m.seq), id.uuidString, origin.rawValue, cause.uuidString, try encode(m)])
        return m
    }
    func opportunity(_ id: UUID) throws {
        try run("INSERT INTO opportunities VALUES(?,1,?)", [id.uuidString, "fixture-" + id.uuidString])
    }
    func messages(after: Int, through: Int, limit: Int, reverse: Bool) throws -> [Message] {
        let order = reverse ? "DESC" : "ASC"
        return try read("SELECT value FROM messages WHERE seq>? AND seq<=? ORDER BY seq \(order) LIMIT ?",
                        [String(after), String(through), String(limit)])
    }
    func message(_ id: UUID) throws -> Message {
        try one("SELECT value FROM messages WHERE id=?", [id.uuidString])
    }
    func operation(_ id: UUID) throws -> Operation? {
        try read("SELECT value FROM operations WHERE id=?", [id.uuidString]).first
    }
    func save(_ op: Operation) throws {
        try run("INSERT INTO operations VALUES(?,?) ON CONFLICT(id) DO UPDATE SET value=excluded.value",
                [op.operation_id.uuidString, try encode(op)])
    }
    func ack(_ input: Ack, at: String) throws -> Delivery {
        guard input.channel == .DESKTOP else { throw Fault.INVALID_REQUEST }
        return try transaction {
            _ = try message(input.message_id)
            let d = Delivery(message_id: input.message_id, channel: .DESKTOP, state: .ACKED, updated_at: at)
            try run("INSERT OR IGNORE INTO delivery VALUES(?,'DESKTOP',?)", [input.message_id.uuidString, try encode(d)])
            return try one("SELECT value FROM delivery WHERE id=? AND channel='DESKTOP'", [input.message_id.uuidString])
        }
    }
}
