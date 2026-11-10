import Foundation

/// Bounded concurrency. Apple limits concurrent on-device requests and a session
/// handles one request at a time, so callers queue here instead of failing.
public actor Gate {
    private let limit: Int
    private var inUse = 0
    private var waiters: [CheckedContinuation<Void, Never>] = []
    public init(limit: Int) { self.limit = max(1, limit) }

    public func acquire() async {
        if inUse < limit { inUse += 1; return }
        await withCheckedContinuation { waiters.append($0) }
    }
    public func release() {
        if !waiters.isEmpty { waiters.removeFirst().resume() } else { inUse -= 1 }
    }
    public func run<T: Sendable>(_ body: @Sendable () async throws -> T) async rethrows -> T {
        await acquire()
        do { let r = try await body(); release(); return r }
        catch { release(); throw error }
    }
}
