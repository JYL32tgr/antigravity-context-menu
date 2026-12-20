//! Zero-tool MCP JSON-RPC 2.0 handler supporting both newline-delimited and
//! `Content-Length` (LSP-style) stdio framing.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

const DEFAULT_MCP_VERSION: &str = "2024-11-05";
const SUPPORTED_MCP_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const MAX_BODY_BYTES: usize = 512 * 1024;
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramingMode {
    Line,
    Lsp,
}

/// Handles a single parsed JSON-RPC 2.0 message.
/// Returns `None` for notifications (messages without an `id` field).
pub fn handle_json_rpc_message(msg: &Value) -> Option<Value> {
    let obj = msg.as_object()?;
    let id = obj.get("id")?;
    if id.is_null() {
        return None;
    }

    let method = obj.get("method").and_then(Value::as_str).unwrap_or("");

    match method {
        "initialize" => {
            let requested = obj
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let protocol_version = if SUPPORTED_MCP_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_MCP_VERSION
            };
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": protocol_version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "context-menu-daemon",
                        "version": SERVER_VERSION
                    }
                }
            }))
        }
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": [] }
        })),
        "resources/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "resources": [] }
        })),
        "resources/templates/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "resourceTemplates": [] }
        })),
        "prompts/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "prompts": [] }
        })),
        _ => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {method}")
            }
        })),
    }
}

/// Dispatches either a single JSON-RPC object or a batch array.
pub fn dispatch_payload(payload: &Value) -> Option<Value> {
    if let Some(arr) = payload.as_array() {
        let out: Vec<Value> = arr.iter().filter_map(handle_json_rpc_message).collect();
        if out.is_empty() {
            None
        } else {
            Some(Value::Array(out))
        }
    } else {
        handle_json_rpc_message(payload)
    }
}

pub fn write_response<W: Write>(writer: &mut W, payload: &Value, mode: FramingMode) -> std::io::Result<()> {
    let serialized = serde_json::to_string(payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    match mode {
        FramingMode::Lsp => {
            write!(writer, "Content-Length: {}\r\n\r\n{}", serialized.len(), serialized)?;
        }
        FramingMode::Line => {
            writeln!(writer, "{serialized}")?;
        }
    }
    writer.flush()
}

/// Runs the blocking MCP stdio loop until EOF or broken pipe.
pub fn serve_stdio<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) {
    let mut mode = FramingMode::Line;
    let mut line = String::new();

    loop {
        line.clear();
        let n = match reader.read_line(&mut line) {
            Ok(bytes) => bytes,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }
        if line.len() > MAX_BODY_BYTES {
            continue;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Handle LSP `Content-Length:` framing if detected.
        if let Some(len_str) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            mode = FramingMode::Lsp;
            let content_len: usize = match len_str.trim().parse() {
                Ok(v) if v <= MAX_BODY_BYTES => v,
                _ => continue,
            };

            // Consume remaining header lines until the blank line separator.
            let mut hdr_line = String::new();
            let mut eof = false;
            loop {
                hdr_line.clear();
                match reader.read_line(&mut hdr_line) {
                    Ok(0) | Err(_) => {
                        eof = true;
                        break;
                    }
                    Ok(_) => {
                        if hdr_line.trim().is_empty() {
                            break;
                        }
                    }
                }
            }
            if eof {
                break;
            }

            let mut body = vec![0u8; content_len];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
                if let Some(resp) = dispatch_payload(&parsed) {
                    if write_response(writer, &resp, mode).is_err() {
                        break;
                    }
                }
            }
            continue;
        }

        // Default newline-delimited JSON-RPC framing.
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            if let Some(resp) = dispatch_payload(&parsed) {
                if write_response(writer, &resp, mode).is_err() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn handles_initialize_and_empty_tools() {
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        });
        let init_resp = handle_json_rpc_message(&init).expect("init response");
        assert_eq!(init_resp["id"], 1);
        assert_eq!(init_resp["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init_resp["result"]["serverInfo"]["name"], "context-menu-daemon");

        let tools = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} });
        let tools_resp = handle_json_rpc_message(&tools).expect("tools response");
        assert_eq!(tools_resp["result"], json!({ "tools": [] }));
    }

    #[test]
    fn ignores_notifications_and_unknown_methods_return_error() {
        let notif = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert!(handle_json_rpc_message(&notif).is_none());

        let unknown = json!({ "jsonrpc": "2.0", "id": 9, "method": "foo/bar" });
        let resp = handle_json_rpc_message(&unknown).expect("error response");
        assert_eq!(resp["error"]["code"], -32601);
    }

    #[test]
    fn serves_line_and_lsp_framed_streams() {
        let line_input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n"
        );
        let mut out = Vec::new();
        serve_stdio(&mut Cursor::new(line_input.as_bytes()), &mut out);
        let text = String::from_utf8(out).expect("utf8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let v2: Value = serde_json::from_str(lines[1]).expect("json");
        assert_eq!(v2["result"]["tools"], json!([]));

        let body = "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\"}";
        let lsp_input = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        let mut lsp_out = Vec::new();
        serve_stdio(&mut Cursor::new(lsp_input.as_bytes()), &mut lsp_out);
        let lsp_text = String::from_utf8(lsp_out).expect("utf8");
        assert!(lsp_text.starts_with("Content-Length: "));
        let (_, json_part) = lsp_text.split_once("\r\n\r\n").expect("header sep");
        let parsed: Value = serde_json::from_str(json_part).expect("json");
        assert_eq!(parsed["id"], 7);
        assert_eq!(parsed["result"]["tools"], json!([]));
    }
}
