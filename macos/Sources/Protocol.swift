import Foundation

// Which MCP protocol revision a request speaks, and what that changes.
//
// Revisions up to 2025-11-25 ("legacy") open with an `initialize` handshake
// and then send bare requests. From 2026-07-28 ("modern") there is no
// handshake: every request carries its protocol version and the client's
// capabilities in `params._meta`, every result carries `resultType`, and a
// client may probe with `server/discover`. This server is dual-era: a request
// with modern `_meta` is served statelessly under the modern rules, anything
// else exactly as before. Same rules and wording as the Rust server's
// protocol.rs; scripts/mcp-protocol.test.mjs checks both over stdio.

/// Revisions served per request, from `_meta`, newest first.
let modernProtocolVersions = ["2026-07-28"]
/// Revisions served after an `initialize` handshake, newest first.
let legacyProtocolVersions = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]
/// The one revision with JSON-RPC batches; 2025-06-18 took them out again.
let batchingProtocolVersion = "2025-03-26"

let metaProtocolVersion = "io.modelcontextprotocol/protocolVersion"
let metaClientCapabilities = "io.modelcontextprotocol/clientCapabilities"
let metaServerInfo = "io.modelcontextprotocol/serverInfo"

/// How long a client may reuse a `tools/list` or `server/discover` answer: the
/// tool list is fixed for the life of the process.
let listTTLMilliseconds = 3_600_000

/// Every protocol revision this server speaks, newest first.
var supportedProtocolVersions: [String] { modernProtocolVersions + legacyProtocolVersions }

/// Echo the `initialize` request's protocol version when it is a legacy one we
/// speak, else offer the newest legacy one, as the handshake revisions ask.
func negotiatedProtocolVersion(_ params: [String: Any]) -> String {
    if let requested = params["protocolVersion"] as? String, legacyProtocolVersions.contains(requested) {
        return requested
    }
    return legacyProtocolVersions[0]
}

enum ProtocolEra: Equatable {
    /// No per-request version: served as before, with or without `initialize`.
    case legacy
    /// The request declared this modern revision in its `_meta`.
    case modern(String)
}

/// A request that cannot be served under any revision.
struct ProtocolRefusal: Error {
    let code: Int
    let message: String
    let data: [String: Any]?
}

/// A request's id: a string or an integer, which never equal each other.
enum RequestID: Equatable {
    case string(String)
    case integer(NSNumber)

    init?(_ raw: Any?) {
        if let text = raw as? String {
            self = .string(text)
        } else if let number = raw as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(),
                  !CFNumberIsFloatType(number as CFNumber) {
            // JSON true and false arrive as an NSNumber too.
            self = .integer(number)
        } else {
            return nil
        }
    }

    /// The id as it goes back into an answer.
    var json: Any {
        switch self {
        case .string(let text): return text
        case .integer(let number): return number
        }
    }
}

/// One JSON-RPC message from the client.
enum ClientMessage {
    case request(id: RequestID, method: String, params: [String: Any])
    case notification(method: String, params: [String: Any])
    /// Not a request that can be run: answered with this error, under the
    /// request's id where it has a usable one, else null.
    case invalid(id: RequestID?, refusal: ProtocolRefusal)
    /// Nothing to answer: a malformed notification, or a response (this server
    /// sends no requests).
    case ignored
}

/// One line from the client, parsed.
enum InboundMessage {
    case one(ClientMessage)
    case batch([ClientMessage])
    case malformed(String)
}

/// Read one parsed message. Same rules as the Rust server's `read_message`.
func readMessage(_ parsed: Any) -> ClientMessage {
    func refuse(_ id: RequestID?, _ code: Int, _ message: String) -> ClientMessage {
        .invalid(id: id, refusal: ProtocolRefusal(code: code, message: message, data: nil))
    }
    guard let map = parsed as? [String: Any] else {
        return refuse(nil, -32600, "Invalid Request: expected a JSON-RPC object with a method")
    }
    let givenID = RequestID(map["id"])
    if map["id"] != nil, givenID == nil {
        return refuse(nil, -32600, "Invalid Request: id must be a string or an integer")
    }
    let givenMethod = map["method"] as? String
    if givenMethod == nil, map["result"] != nil || map["error"] != nil { return .ignored }
    let raw = map["params"]
    let givenParams: [String: Any]? = (raw == nil || raw is NSNull) ? [:] : raw as? [String: Any]
    let versioned = (map["jsonrpc"] as? String) == "2.0"
    guard let id = givenID else {
        guard versioned, let method = givenMethod, let params = givenParams else { return .ignored }
        return .notification(method: method, params: params)
    }
    guard versioned else { return refuse(id, -32600, "Invalid Request: jsonrpc must be \"2.0\"") }
    guard let method = givenMethod else {
        return refuse(id, -32600, "Invalid Request: expected a JSON-RPC object with a method")
    }
    guard let params = givenParams else { return refuse(id, -32602, "params must be an object") }
    return .request(id: id, method: method, params: params)
}

/// Read one line from the client.
func readInbound(_ line: Data) -> InboundMessage {
    guard String(data: line, encoding: .utf8) != nil else { return .malformed("the line is not UTF-8") }
    do {
        let parsed = try JSONSerialization.jsonObject(with: line, options: .fragmentsAllowed)
        if let messages = parsed as? [Any] { return .batch(messages.map(readMessage)) }
        return .one(readMessage(parsed))
    } catch {
        return .malformed(error.localizedDescription)
    }
}

/// Why a tools/call cannot reach a tool, or nil. What the tool then makes of
/// its arguments is a tool error, which the model reads and can act on.
func toolCallRefusal(_ params: [String: Any], known: Set<String>) -> ProtocolRefusal? {
    func refuse(_ message: String) -> ProtocolRefusal { ProtocolRefusal(code: -32602, message: message, data: nil) }
    guard let name = params["name"] as? String else { return refuse("missing tool name") }
    guard known.contains(name) else { return refuse("Unknown tool: \(name)") }
    if let args = params["arguments"], !(args is NSNull), !(args is [String: Any]) {
        return refuse("arguments must be an object")
    }
    return nil
}

/// Decide which revision `method` with `params` is answered under. See
/// `classify` in the Rust server for the rules; the two must agree.
func classifyRequest(_ method: String, _ params: [String: Any]) -> Result<ProtocolEra, ProtocolRefusal> {
    if method == "initialize" { return .success(.legacy) }
    let meta = params["_meta"] as? [String: Any]
    guard let raw = meta?[metaProtocolVersion] else {
        if method == "server/discover" {
            return .failure(ProtocolRefusal(
                code: -32602,
                message: "server/discover needs _meta[\"\(metaProtocolVersion)\"] and _meta[\"\(metaClientCapabilities)\"]; "
                    + "this server supports \(supportedProtocolVersions.joined(separator: ", "))",
                data: nil))
        }
        return .success(.legacy)
    }
    guard let requested = raw as? String else {
        return .failure(ProtocolRefusal(
            code: -32602, message: "_meta[\"\(metaProtocolVersion)\"] must be a string", data: nil))
    }
    guard modernProtocolVersions.contains(requested) else {
        return .failure(ProtocolRefusal(
            code: -32022, message: "Unsupported protocol version",
            data: ["supported": supportedProtocolVersions, "requested": requested]))
    }
    guard meta?[metaClientCapabilities] is [String: Any] else {
        return .failure(ProtocolRefusal(
            code: -32602,
            message: "missing required _meta[\"\(metaClientCapabilities)\"] (an object; {} when the client declares none)",
            data: nil))
    }
    return .success(.modern(requested))
}

/// The modern envelope on a result: `resultType`, and the server naming
/// itself in `_meta`. Fields the result already has are kept.
func completeModernResult(_ result: [String: Any], serverInfo: [String: Any]) -> [String: Any] {
    var out = result
    if out["resultType"] == nil { out["resultType"] = "complete" }
    var meta = out["_meta"] as? [String: Any] ?? [:]
    if meta[metaServerInfo] == nil { meta[metaServerInfo] = serverInfo }
    out["_meta"] = meta
    return out
}

/// Mark a list result cacheable, as 2026-07-28 requires of `tools/list` and
/// `server/discover`. Private: the list depends on this machine's settings.
func cacheableResult(_ result: [String: Any]) -> [String: Any] {
    var out = result
    out["ttlMs"] = listTTLMilliseconds
    out["cacheScope"] = "private"
    return out
}
