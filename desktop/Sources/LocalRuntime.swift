import Foundation
import Darwin

// Lifetime is tied to this object, not an integer captured by a later callback.
// shutdown wakes poll. close runs only after reader and queued writers let go.
private final class LocalSocket: @unchecked Sendable {
    let fd: Int32
    private let writes = DispatchQueue(label: "dev.kouhai.writer")
    init() throws {
        fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw Fault.STORE_UNAVAILABLE }
    }
    deinit { Darwin.close(fd) }
    func stop() { shutdown(fd, SHUT_RDWR) }

    private static func stamp(_ path: String) throws -> stat {
        let parent = (path as NSString).deletingLastPathComponent
        guard let real = realpath(parent, nil) else { throw Fault.STORE_UNAVAILABLE }
        defer { free(real) }
        var d = stat(), s = stat()
        guard String(cString: real) == parent,
              lstat(parent, &d) == 0, d.st_uid == geteuid(), d.st_mode & S_IFMT == S_IFDIR,
              d.st_mode & 0o777 == 0o700,
              lstat(path, &s) == 0, s.st_uid == geteuid(), s.st_mode & S_IFMT == S_IFSOCK,
              s.st_nlink == 1, s.st_mode & 0o777 == 0o600 else { throw Fault.PERMISSION_DENIED }
        return s
    }
    private func wait(_ events: Int32, ms: Int32) throws -> Bool {
        var p = pollfd(fd: fd, events: Int16(events), revents: 0)
        let n = Darwin.poll(&p, 1, ms)
        if n == 0 || (n < 0 && errno == EINTR) { return false }
        guard n == 1, p.revents & Int16(events) != 0 else { throw Fault.STORE_UNAVAILABLE }
        return true
    }
    func connect(_ path: String) throws {
        let before = try Self.stamp(path)
        var addr = sockaddr_un()
        let size = MemoryLayout<sockaddr_un>.size
        let bytes = Array(path.utf8CString)
        guard bytes.count <= MemoryLayout.size(ofValue: addr.sun_path),
              !bytes.dropLast().contains(0) else { throw Fault.INVALID_REQUEST }
        addr.sun_family = sa_family_t(AF_UNIX)
        addr.sun_len = UInt8(size)
        withUnsafeMutableBytes(of: &addr.sun_path) { dest in bytes.withUnsafeBytes { dest.copyBytes(from: $0) } }
        var yes: Int32 = 1
        guard fcntl(fd, F_SETFL, O_NONBLOCK) == 0,
              setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, 4) == 0 else { throw Fault.STORE_UNAVAILABLE }
        let rc = withUnsafePointer(to: &addr) { p in
            p.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(fd, $0, socklen_t(size)) }
        }
        if rc != 0 {
            var error: Int32 = 0, len: socklen_t = 4
            guard errno == EINPROGRESS, try wait(POLLOUT, ms: 1800),
                  getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &len) == 0, error == 0
            else { throw Fault.STORE_UNAVAILABLE }
        }
        let after = try Self.stamp(path)
        var user: uid_t = 0, group: gid_t = 0, pid: pid_t = 0, len: socklen_t = 4
        guard before.st_dev == after.st_dev, before.st_ino == after.st_ino,
              getpeereid(fd, &user, &group) == 0, user == geteuid(),
              getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &len) == 0, pid > 0
        else { throw Fault.PERMISSION_DENIED }
    }
    func write(_ data: Data) {
        writes.async { [self] in
            do {
                let deadline = ContinuousClock.now + .seconds(4)
                try data.withUnsafeBytes { (p: UnsafeRawBufferPointer) in
                    var offset = 0
                    while offset < p.count {
                        guard .now < deadline else { throw Fault.STORE_UNAVAILABLE }
                        if try !wait(POLLOUT, ms: 250) { continue }
                        let n = Darwin.write(fd, p.baseAddress! + offset, p.count - offset)
                        if n < 0 && (errno == EAGAIN || errno == EINTR) { continue }
                        guard n > 0 else { throw Fault.STORE_UNAVAILABLE }
                        offset += n
                    }
                }
            } catch { stop() }
        }
    }
    func read(_ deliver: @Sendable (Data) async throws -> Void) async throws {
        var buf = [UInt8](repeating: 0, count: 16384), codec = NDJSON()
        var deadline: ContinuousClock.Instant?
        while !Task.isCancelled {
            if let end = deadline, .now > end { throw Fault.INVALID_REQUEST }
            if try !wait(POLLIN, ms: 500) { continue }
            let n = Darwin.read(fd, &buf, buf.count)
            if n < 0 && (errno == EINTR || errno == EAGAIN) { continue }
            guard n > 0 else { throw Fault.STORE_UNAVAILABLE }
            let data = Data(buf.prefix(n))
            let frames = try codec.feed(data)
            if !frames.isEmpty { deadline = nil }
            if data.last != 10 && deadline == nil { deadline = .now + .seconds(5) }
            // Backpressure: never enqueue an unbounded number of MainActor tasks.
            for frame in frames { try await deliver(frame) }
        }
    }
}

@MainActor final class LocalRuntime: RuntimeClient {
    let mode = Mode.DRY_RUN
    var receive: ((Data?) -> Void)?
    private let path: String
    private var socket: LocalSocket?
    private var reader: Task<Void, Never>?
    private struct Request {
        let continuation: CheckedContinuation<Data, Error>
        let timeout: Task<Void, Never>
    }
    private var pending: [UUID: Request] = [:]
    init(path: String) { self.path = path }

    func open() async throws {
        close()
        let link = try LocalSocket()
        let path = self.path
        try await Task.detached { try link.connect(path) }.value
        socket = link
        reader = Task.detached { [weak self] in
            do {
                try await link.read { [weak self] bytes in
                    try await self?.route(bytes, from: link)
                }
            } catch { await self?.lost(link) }
        }
    }
    private func route(_ bytes: Data, from link: LocalSocket) throws {
        guard socket === link else { throw Fault.STORE_UNAVAILABLE }
        let packet = try Packet(bytes, expecting: mode)
        if packet.header.kind == .event { receive?(bytes); return }
        guard [.ok, .error].contains(packet.header.kind),
              let request = pending.removeValue(forKey: packet.header.id) else { throw Fault.INVALID_REQUEST }
        request.timeout.cancel()
        request.continuation.resume(returning: bytes)
    }
    func exchange(_ request: Data) async throws -> Data {
        let key = try Packet(request, expecting: mode).header.id
        guard let socket, pending.count < 128, pending[key] == nil else { throw Fault.STORE_UNAVAILABLE }
        return try await withCheckedThrowingContinuation { continuation in
            let timeout = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(5)) } catch { return }
                self?.lost(socket)
            }
            pending[key] = Request(continuation: continuation, timeout: timeout)
            socket.write(request)
        }
    }
    private func lost(_ link: LocalSocket) {
        guard socket === link else { return }
        close()
        receive?(nil)
    }
    func close() {
        socket?.stop()
        socket = nil
        reader?.cancel()
        reader = nil
        for request in pending.values {
            request.timeout.cancel()
            request.continuation.resume(throwing: Fault.STORE_UNAVAILABLE)
        }
        pending.removeAll()
    }
}
