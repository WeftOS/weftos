import Foundation
import Network
import WeftAppleCore

/// Loopback-only HTTP/1.1 listener. Refuses any non-loopback host and pins the
/// local endpoint to 127.0.0.1, so the shim is never reachable off-box.
final class Flag: @unchecked Sendable { private var used = false; func take() -> Bool { if used { return false }; used = true; return true } }

public final class LoopbackServer: @unchecked Sendable {
    public static func isLoopbackHost(_ h: String) -> Bool { h == "127.0.0.1" || h == "localhost" }

    private let listener: NWListener
    private let router: Router
    private let queue = DispatchQueue(label: "weft-apple-shim.net")
    public private(set) var port: Int

    public init(shim: Shim, host: String = "127.0.0.1", port: Int) throws {
        guard Self.isLoopbackHost(host) else { throw ShimError.invalidRequest("refusing to bind non-loopback host '\(host)'") }
        guard (0...65535).contains(port) else { throw ShimError.invalidRequest("bad port") }
        let params = NWParameters.tcp
        params.acceptLocalOnly = true
        params.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: NWEndpoint.Port(rawValue: UInt16(port)) ?? .any)
        listener = try NWListener(using: params)
        self.port = port
        router = Router(shim: shim, port: port)
    }

    /// Starts listening; returns the bound port (useful with port 0).
    public func start() async throws -> Int {
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Int, Error>) in
            let once = NSLock(); let flag = Flag()
            listener.stateUpdateHandler = { [self] st in
                switch st {
                case .ready where once.withLock({ flag.take() }): port = Int(listener.port?.rawValue ?? UInt16(port)); c.resume(returning: port)
                case .failed(let e) where once.withLock({ flag.take() }): c.resume(throwing: e)
                default: break
                }
            }
            listener.newConnectionHandler = { [self] conn in handle(conn) }
            listener.start(queue: queue)
        }
    }

    public func stop() { listener.cancel() }

    private func handle(_ conn: NWConnection) {
        // Loopback only, enforced a second time on the remote endpoint.
        if case .hostPort(let h, _) = conn.endpoint {
            let s = "\(h)"
            if !(s.hasPrefix("127.") || s == "::1" || s.hasPrefix("::ffff:127.")) { conn.cancel(); return }
        }
        conn.start(queue: queue)
        Task { await self.serve(conn) }
    }

    private func recv(_ c: NWConnection) async throws -> Data? {
        try await withCheckedThrowingContinuation { k in
            c.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { d, _, fin, e in
                if let e { k.resume(throwing: e) } else if let d, !d.isEmpty { k.resume(returning: d) } else { k.resume(returning: fin ? nil : Data()) }
            }
        }
    }
    private func send(_ c: NWConnection, _ d: Data) async throws {
        try await withCheckedThrowingContinuation { (k: CheckedContinuation<Void, Error>) in
            c.send(content: d, completion: .contentProcessed { e in if let e { k.resume(throwing: e) } else { k.resume() } })
        }
    }

    private func serve(_ c: NWConnection) async {
        defer { c.cancel() }
        var parser = HTTPRequestParser()
        var sentContinue = false
        do {
            while true {
                guard let d = try await recv(c) else { return }
                let st = try parser.append(d)
                if st == .complete { break }
                if parser.needsContinue, !sentContinue { sentContinue = true; try await send(c, Data("HTTP/1.1 100 Continue\r\n\r\n".utf8)) }
            }
        } catch {
            let status: Int
            if let e = error as? HTTPParseError, e == .tooLarge { status = 413 } else { status = 400 }
            let body = Data(JSONValue.object(["error": .object(["message": .string("\(error)"), "code": .string("bad_http")])]).serialized().utf8)
            try? await send(c, HTTPFormat.head(status: status, contentType: "application/json", length: body.count) + body)
            return
        }
        guard let req = parser.request() else { return }
        let resp = await router.handle(req)
        do {
            switch resp.body {
            case .data(let b): try await send(c, HTTPFormat.head(status: resp.status, contentType: resp.contentType, length: b.count) + b)
            case .stream(let s):
                try await send(c, HTTPFormat.head(status: resp.status, contentType: resp.contentType, length: nil))
                for try await chunk in s { try await send(c, HTTPFormat.chunk(chunk)) }
                try await send(c, HTTPFormat.lastChunk)
            }
        } catch { /* client went away */ }
    }
}
