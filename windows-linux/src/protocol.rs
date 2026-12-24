//! Which MCP protocol revision a request speaks, and what that changes.
//!
//! Revisions up to 2025-11-25 ("legacy") open with an `initialize` handshake
//! and then send bare requests. From 2026-07-28 ("modern") there is no
//! handshake: every request carries its protocol version and the client's
//! capabilities in `params._meta`, every result carries `resultType`, and a
//! client may probe with `server/discover`. This server is dual-era, as the
//! 2026-07-28 versioning rules allow: a request with modern `_meta` is served
//! statelessly under the modern rules, anything else exactly as before. The
//! tool surface is the same in both, so only the envelope differs.
//!
//! The macOS server implements the same rules in Swift (`Protocol.swift`), and
//! `scripts/mcp-protocol.test.mjs` checks both binaries over stdio.

use serde_json::{Map, Value, json};

/// Revisions served per request, from `_meta`, newest first.
pub const MODERN_PROTOCOL_VERSIONS: [&str; 1] = ["2026-07-28"];
/// Revisions served after an `initialize` handshake, newest first.
pub const LEGACY_PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// The one revision with JSON-RPC batches; 2025-06-18 took them out again.
pub const BATCHING_PROTOCOL_VERSION: &str = "2025-03-26";

pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// JSON-RPC "Invalid Request": valid JSON that is not a request.
pub const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC "Method not found".
pub const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC "Invalid params": a modern request missing a required `_meta`
/// field, or a tools/call that names no tool this server has.
pub const INVALID_PARAMS: i64 = -32602;
/// The MCP `UnsupportedProtocolVersionError` code (2026-07-28 numbering).
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// How long a client may reuse a `tools/list` or `server/discover` answer.
/// The tool list is fixed for the life of the process (the environment that
/// hides the browser tools is read at start), so an hour only bounds how long
/// a client keeps a list across a server upgrade it did not restart for.
pub const LIST_TTL_MS: u64 = 3_600_000;

/// Every protocol revision this server speaks, newest first.
pub fn supported_versions() -> Vec<&'static str> {
    MODERN_PROTOCOL_VERSIONS.iter().chain(LEGACY_PROTOCOL_VERSIONS.iter()).copied().collect()
}

/// Echo the `initialize` request's protocol version when it is a legacy one
/// we speak, else offer the newest legacy one, as the handshake revisions ask.
pub fn negotiate_legacy_version(params: &Value) -> &'static str {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    LEGACY_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|version| Some(*version) == requested)
        .unwrap_or(LEGACY_PROTOCOL_VERSIONS[0])
}

/// The revision rules one request is answered under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Era {
    /// No per-request version: the request is served as before, whether or not
    /// an `initialize` came first (clients that skip it have always worked).
    Legacy,
    /// The request declared this modern revision in its `_meta`.
    Modern(&'static str),
}

/// A request that cannot be served under any revision: answered with this
/// JSON-RPC error instead of a result.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl ProtocolError {
    fn invalid(message: impl Into<String>) -> Self {
        Self { code: INVALID_PARAMS, message: message.into(), data: None }
    }
}

/// One JSON-RPC message from the client.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    /// Not a request that can be run: answered with this error, under the
    /// request's id where it has a usable one, else null.
    Invalid { id: Value, error: ProtocolError },
    /// Nothing to answer: a malformed notification, or a response (this server
    /// sends no requests).
    Ignored,
}

/// Read one parsed message. A batch (an array) is taken apart by the caller.
pub fn read_message(message: &Value) -> Message {
    let refuse = |id: &Value, code: i64, text: &str| Message::Invalid {
        id: id.clone(),
        error: ProtocolError { code, message: text.to_string(), data: None },
    };
    let Some(map) = message.as_object() else {
        return refuse(&Value::Null, INVALID_REQUEST, "Invalid Request: expected a JSON-RPC object with a method");
    };
    let id = map.get("id");
    if let Some(id) = id
        && !(id.is_string() || id.is_i64() || id.is_u64())
    {
        return refuse(&Value::Null, INVALID_REQUEST, "Invalid Request: id must be a string or an integer");
    }
    let method = map.get("method").and_then(Value::as_str);
    if method.is_none() && (map.contains_key("result") || map.contains_key("error")) {
        return Message::Ignored;
    }
    let params = match map.get("params") {
        None | Some(Value::Null) => Some(json!({})),
        Some(params) => params.is_object().then(|| params.clone()),
    };
    let versioned = map.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
    let Some(id) = id else {
        return match (versioned, method, params) {
            (true, Some(method), Some(params)) => Message::Notification { method: method.to_string(), params },
            _ => Message::Ignored,
        };
    };
    if !versioned {
        return refuse(id, INVALID_REQUEST, "Invalid Request: jsonrpc must be \"2.0\"");
    }
    let Some(method) = method else {
        return refuse(id, INVALID_REQUEST, "Invalid Request: expected a JSON-RPC object with a method");
    };
    let Some(params) = params else {
        return refuse(id, INVALID_PARAMS, "params must be an object");
    };
    Message::Request { id: id.clone(), method: method.to_string(), params }
}

/// Check a tools/call before anything runs. What the tool then makes of its
/// arguments is a tool error, which the model reads and can act on; this is
/// for a call that could not reach a tool at all.
pub fn check_tool_call(params: &Value, known: impl Fn(&str) -> bool) -> Result<(), ProtocolError> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(ProtocolError::invalid("missing tool name"));
    };
    if !known(name) {
        return Err(ProtocolError::invalid(format!("Unknown tool: {name}")));
    }
    if params.get("arguments").is_some_and(|args| !args.is_object() && !args.is_null()) {
        return Err(ProtocolError::invalid("arguments must be an object"));
    }
    Ok(())
}

/// Decide which revision `method` with `params` is answered under.
///
/// `initialize` always selects legacy semantics. A request whose `_meta`
/// names a protocol version is modern: the version must be one this server
/// implements (else `UnsupportedProtocolVersionError` listing the ones it
/// does), and the required client capabilities must be present (else Invalid
/// params). `server/discover` exists only in the modern revisions, so without
/// the version it is malformed too.
pub fn classify(method: &str, params: &Value) -> Result<Era, ProtocolError> {
    if method == "initialize" {
        return Ok(Era::Legacy);
    }
    let meta = params.get("_meta").and_then(Value::as_object);
    let Some(raw) = meta.and_then(|meta| meta.get(META_PROTOCOL_VERSION)) else {
        if method == "server/discover" {
            return Err(ProtocolError::invalid(format!(
                "server/discover needs _meta[\"{META_PROTOCOL_VERSION}\"] and _meta[\"{META_CLIENT_CAPABILITIES}\"]; \
                 this server supports {}",
                supported_versions().join(", ")
            )));
        }
        return Ok(Era::Legacy);
    };
    let Some(requested) = raw.as_str() else {
        return Err(ProtocolError::invalid(format!("_meta[\"{META_PROTOCOL_VERSION}\"] must be a string")));
    };
    let Some(version) = MODERN_PROTOCOL_VERSIONS.iter().copied().find(|version| *version == requested) else {
        return Err(ProtocolError {
            code: UNSUPPORTED_PROTOCOL_VERSION,
            message: "Unsupported protocol version".to_string(),
            data: Some(json!({ "supported": supported_versions(), "requested": requested })),
        });
    };
    if !meta.and_then(|meta| meta.get(META_CLIENT_CAPABILITIES)).is_some_and(Value::is_object) {
        return Err(ProtocolError::invalid(format!(
            "missing required _meta[\"{META_CLIENT_CAPABILITIES}\"] (an object; {{}} when the client declares none)"
        )));
    }
    Ok(Era::Modern(version))
}

/// The modern envelope on a result: `resultType`, and the server naming
/// itself in `_meta`, since there is no handshake that did. Fields the result
/// already has are kept.
pub fn complete_modern_result(mut result: Value, server_info: &Value) -> Value {
    if let Some(map) = result.as_object_mut() {
        map.entry("resultType").or_insert_with(|| json!("complete"));
        let meta = map.entry("_meta").or_insert_with(|| Value::Object(Map::new()));
        if let Some(meta) = meta.as_object_mut() {
            meta.entry(META_SERVER_INFO).or_insert_with(|| server_info.clone());
        }
    }
    result
}

/// Mark a list result cacheable, as 2026-07-28 requires of `tools/list` and
/// `server/discover`. Private: the list depends on this machine's settings.
pub fn cacheable(mut result: Value) -> Value {
    if let Some(map) = result.as_object_mut() {
        map.insert("ttlMs".into(), json!(LIST_TTL_MS));
        map.insert("cacheScope".into(), json!("private"));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modern(version: &str) -> Value {
        json!({ "_meta": {
            META_PROTOCOL_VERSION: version,
            META_CLIENT_CAPABILITIES: {},
            "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" }
        } })
    }

    #[test]
    fn requests_without_meta_are_legacy_and_initialize_always_is() {
        assert_eq!(classify("tools/list", &json!({})), Ok(Era::Legacy));
        assert_eq!(classify("tools/call", &json!({ "name": "wait" })), Ok(Era::Legacy));
        assert_eq!(classify("initialize", &modern("2026-07-28")), Ok(Era::Legacy));
        assert_eq!(classify("tools/list", &json!({ "_meta": { "progressToken": 1 } })), Ok(Era::Legacy));
    }

    #[test]
    fn a_supported_modern_version_is_served_statelessly() {
        assert_eq!(classify("tools/list", &modern("2026-07-28")), Ok(Era::Modern("2026-07-28")));
        assert_eq!(classify("server/discover", &modern("2026-07-28")), Ok(Era::Modern("2026-07-28")));
    }

    #[test]
    fn an_unknown_version_is_refused_with_the_supported_list() {
        let error = classify("tools/list", &modern("1900-01-01")).unwrap_err();
        assert_eq!(error.code, -32022);
        assert_eq!(error.message, "Unsupported protocol version");
        let data = error.data.expect("data");
        assert_eq!(data["requested"], json!("1900-01-01"));
        assert_eq!(data["supported"][0], json!("2026-07-28"));
        assert!(data["supported"].as_array().unwrap().contains(&json!("2025-11-25")));
        // A legacy revision named per request is not a modern one.
        assert_eq!(classify("tools/list", &modern("2025-11-25")).unwrap_err().code, -32022);
    }

    #[test]
    fn missing_required_meta_is_invalid_params() {
        let no_caps = json!({ "_meta": { META_PROTOCOL_VERSION: "2026-07-28" } });
        assert_eq!(classify("tools/list", &no_caps).unwrap_err().code, -32602);
        let bad_version = json!({ "_meta": { META_PROTOCOL_VERSION: 20260728, META_CLIENT_CAPABILITIES: {} } });
        assert_eq!(classify("tools/list", &bad_version).unwrap_err().code, -32602);
        let error = classify("server/discover", &json!({})).unwrap_err();
        assert_eq!(error.code, -32602);
        assert!(error.message.contains("2026-07-28"), "names what it supports: {}", error.message);
    }

    #[test]
    fn legacy_negotiation_echoes_only_legacy_versions() {
        for version in LEGACY_PROTOCOL_VERSIONS {
            assert_eq!(negotiate_legacy_version(&json!({ "protocolVersion": version })), version);
        }
        assert_eq!(negotiate_legacy_version(&json!({ "protocolVersion": "2026-07-28" })), "2025-11-25");
        assert_eq!(negotiate_legacy_version(&json!({})), "2025-11-25");
    }

    #[test]
    fn messages_are_read_or_refused_by_the_json_rpc_rules() {
        let code = |message: Value| match read_message(&message) {
            Message::Invalid { id, error } => (id, error.code),
            other => panic!("{message} was read as {other:?}"),
        };
        assert_eq!(
            read_message(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
            Message::Request { id: json!(1), method: "ping".into(), params: json!({}) }
        );
        assert_eq!(
            read_message(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": null })),
            Message::Notification { method: "notifications/initialized".into(), params: json!({}) }
        );
        assert_eq!(code(json!(42)), (Value::Null, -32600));
        assert_eq!(code(json!({ "jsonrpc": "2.0", "id": null, "method": "ping" })), (Value::Null, -32600));
        assert_eq!(code(json!({ "jsonrpc": "2.0", "id": 1.5, "method": "ping" })), (Value::Null, -32600));
        assert_eq!(code(json!({ "jsonrpc": "2.0", "id": true, "method": "ping" })), (Value::Null, -32600));
        assert_eq!(code(json!({ "id": "a", "method": "ping" })), (json!("a"), -32600));
        assert_eq!(code(json!({ "jsonrpc": "2.0", "id": 2 })), (json!(2), -32600));
        assert_eq!(code(json!({ "jsonrpc": "2.0", "id": 3, "method": "ping", "params": [1] })), (json!(3), -32602));
        // Never answered: a notification has nobody waiting, and this server asked nothing.
        assert_eq!(read_message(&json!({ "jsonrpc": "2.0" })), Message::Ignored);
        assert_eq!(read_message(&json!({ "method": "notifications/cancelled" })), Message::Ignored);
        assert_eq!(read_message(&json!({ "jsonrpc": "2.0", "id": 4, "result": {} })), Message::Ignored);
    }

    #[test]
    fn a_tools_call_must_name_a_known_tool() {
        let check = |params: Value| check_tool_call(&params, |name| name == "wait").map_err(|error| error.code);
        assert_eq!(check(json!({ "name": "wait" })), Ok(()));
        assert_eq!(check(json!({ "name": "wait", "arguments": null })), Ok(()));
        assert_eq!(check(json!({ "name": "wait", "arguments": { "seconds": -1 } })), Ok(()), "the tool's to refuse");
        assert_eq!(check(json!({ "name": "nope" })), Err(-32602));
        assert_eq!(check(json!({})), Err(-32602));
        assert_eq!(check(json!({ "name": "wait", "arguments": "x" })), Err(-32602));
    }

    #[test]
    fn modern_results_carry_result_type_and_server_info() {
        let info = json!({ "name": "mt-desktop", "version": "1" });
        let result = complete_modern_result(json!({ "content": [], "isError": false }), &info);
        assert_eq!(result["resultType"], json!("complete"));
        assert_eq!(result["_meta"][META_SERVER_INFO], info);
        let listed = cacheable(json!({ "tools": [] }));
        assert_eq!(listed["ttlMs"], json!(LIST_TTL_MS));
        assert_eq!(listed["cacheScope"], json!("private"));
    }
}
