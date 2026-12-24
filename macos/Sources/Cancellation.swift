import Foundation

// Requests the client has cancelled.
//
// A client gives up on a request by sending `notifications/cancelled` with its
// id. The server then stops the work as soon as it can and never answers that
// request. stdin is read on a thread of its own, so the notification is seen
// while the call it names is still running; requests themselves still run one
// at a time, in order. Same rules as the Rust server's cancel.rs.

/// The requests read from stdin and not finished yet, in the order they came.
struct OpenRequests {
    private struct Open {
        let id: RequestID
        var running = false
        var cancelled = false
    }

    private var open: [Open] = []

    mutating func arrived(_ id: RequestID) { open.append(Open(id: id)) }

    /// Mark a request cancelled. An id that is unknown or already answered is
    /// ignored. True when the request is the one running now.
    mutating func cancel(_ id: RequestID) -> Bool {
        guard let at = open.firstIndex(where: { $0.id == id && !$0.cancelled }) else { return false }
        open[at].cancelled = true
        return open[at].running
    }

    /// Start a request. False when it was cancelled while it waited its turn:
    /// it must not run, and must not be answered.
    mutating func begin(_ id: RequestID) -> Bool {
        guard let at = open.firstIndex(where: { $0.id == id && !$0.running }) else { return true }
        if open[at].cancelled {
            open.remove(at: at)
            return false
        }
        open[at].running = true
        return true
    }

    /// End a request. False when it was cancelled meanwhile: no answer.
    mutating func finish(_ id: RequestID) -> Bool {
        guard let at = open.firstIndex(where: { $0.id == id && $0.running }) else { return true }
        return !open.remove(at: at).cancelled
    }
}

final class Cancellation: @unchecked Sendable {
    static let shared = Cancellation()

    /// What a tool returns when its request was cancelled. The client never
    /// sees it: a cancelled request gets no answer. It ends run_steps and
    /// run_script.
    static let text = "error: cancelled: the client cancelled this request"

    private let lock = NSLock()
    private var requests = OpenRequests()
    private var runningCancelled = false
    /// The thread running the client's request.
    private var serving: Thread?

    func arrived(_ id: RequestID) {
        lock.lock()
        defer { lock.unlock() }
        requests.arrived(id)
    }

    func cancel(_ id: RequestID) {
        lock.lock()
        defer { lock.unlock() }
        if requests.cancel(id) { runningCancelled = true }
    }

    func begin(_ id: RequestID) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        runningCancelled = false
        let runs = requests.begin(id)
        serving = runs ? Thread.current : nil
        return runs
    }

    func finish(_ id: RequestID) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        runningCancelled = false
        serving = nil
        return requests.finish(id)
    }

    /// Take a request that will not run off the list. False when it was
    /// cancelled, so it is not to be answered either.
    func drop(_ id: RequestID) -> Bool { begin(id) && finish(id) }

    /// The request running now was cancelled.
    var isRequested: Bool {
        lock.lock()
        defer { lock.unlock() }
        return runningCancelled
    }

    /// `isRequested`, for work that other threads do too: a browser call this
    /// server passes on for another MCP server is not part of our client's
    /// request.
    var isRequestedHere: Bool {
        lock.lock()
        defer { lock.unlock() }
        return runningCancelled && serving === Thread.current
    }
}

/// Messages on their way from the stdin thread to the one that runs them.
final class InboundQueue: @unchecked Sendable {
    private let condition = NSCondition()
    private var waiting: [InboundMessage] = []
    private var closed = false

    func push(_ message: InboundMessage) {
        condition.lock()
        waiting.append(message)
        condition.signal()
        condition.unlock()
    }

    /// No more will come. What was pushed before is still handed out.
    func close() {
        condition.lock()
        closed = true
        condition.signal()
        condition.unlock()
    }

    /// The next message, waiting for one; nil once closed and empty.
    func next() -> InboundMessage? {
        condition.lock()
        defer { condition.unlock() }
        while waiting.isEmpty {
            if closed { return nil }
            condition.wait()
        }
        return waiting.removeFirst()
    }
}

/// One line of stdin with its line ending, or nil at its end. Bytes, not text:
/// `readLine` mends a line that is not UTF-8 instead of letting it be refused.
func readInputLine() -> Data? {
    var buffer: UnsafeMutablePointer<CChar>?
    var capacity = 0
    defer { free(buffer) }
    let count = getline(&buffer, &capacity, stdin)
    guard count > 0, let bytes = buffer else { return nil }
    return Data(bytes: bytes, count: count)
}
