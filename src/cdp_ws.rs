//! Minimal pure-Rust loopback HTTP GET & RFC 6455 WebSocket client for short-lived
//! Chrome DevTools Protocol (`Runtime.evaluate`) calls.
//!
//! Deliberately never sends `Runtime.enable` so V8 console message retention cannot leak memory.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

use serde_json::{json, Value};

const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
struct ParsedWsUrl {
    host_header: String,
    addr: SocketAddr,
    path: String,
}

fn parse_loopback_ws_url(ws_url: &str) -> Option<ParsedWsUrl> {
    let rest = ws_url
        .strip_prefix("ws://")
        .or_else(|| ws_url.strip_prefix("WS://"))?;
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    let (ip, port_str, host_header) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let (host, tail) = after_bracket.split_once(']')?;
        if host != "::1" {
            return None;
        }
        let port_str = tail.strip_prefix(':')?;
        (
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            port_str,
            format!("[::1]:{port_str}"),
        )
    } else {
        let (host, port_str) = authority.rsplit_once(':')?;
        let ip = if host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost") {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else {
            return None;
        };
        (ip, port_str, format!("{host}:{port_str}"))
    };

    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }

    Some(ParsedWsUrl {
        host_header,
        addr: SocketAddr::new(ip, port),
        path: path_part.to_string(),
    })
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked_body(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let rel_end = match raw[pos..].windows(2).position(|w| w == b"\r\n") {
            Some(i) => i,
            None => break,
        };
        let size_line = match std::str::from_utf8(&raw[pos..pos + rel_end]) {
            Ok(s) => s,
            Err(_) => break,
        };
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = match usize::from_str_radix(hex_part, 16) {
            Ok(v) => v,
            Err(_) => break,
        };
        pos += rel_end + 2;
        if chunk_len == 0 {
            break;
        }
        if pos + chunk_len > raw.len() {
            break;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    out
}

/// Fetches `http://127.0.0.1:<port>/json/list` and returns parsed JSON targets.
pub fn fetch_local_json_list(port: u16, timeout_ms: u64) -> Vec<Value> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let timeout = Duration::from_millis(timeout_ms.max(200));
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!(
        "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return Vec::new();
    }

    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > MAX_HTTP_RESPONSE_BYTES {
                    return Vec::new();
                }
                raw.extend_from_slice(&tmp[..n]);
            }
            Err(_) => break,
        }
    }

    let header_end = match find_header_end(&raw) {
        Some(idx) => idx,
        None => return Vec::new(),
    };
    let headers = match std::str::from_utf8(&raw[..header_end]) {
        Ok(h) => h,
        Err(_) => return Vec::new(),
    };
    let status_line = headers.lines().next().unwrap_or("");
    if !status_line.contains(" 200") {
        return Vec::new();
    }

    let body_raw = &raw[header_end + 4..];
    let is_chunked = headers
        .lines()
        .any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let decoded = if is_chunked {
        decode_chunked_body(body_raw)
    } else {
        body_raw.to_vec()
    };

    serde_json::from_slice::<Value>(&decoded)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

struct BufferedStream {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl BufferedStream {
    fn new(stream: TcpStream, leftover: Vec<u8>) -> Self {
        Self {
            stream,
            buf: leftover,
            pos: 0,
        }
    }

    fn read_exact_bytes(&mut self, out: &mut [u8]) -> std::io::Result<()> {
        let mut written = 0usize;
        while written < out.len() {
            if self.pos < self.buf.len() {
                let avail = self.buf.len() - self.pos;
                let take = avail.min(out.len() - written);
                out[written..written + take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
                written += take;
                if self.pos >= self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
            } else {
                let n = self.stream.read(&mut out[written..])?;
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "ws eof",
                    ));
                }
                written += n;
            }
        }
        Ok(())
    }

    fn write_masked_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut mask = [0u8; 4];
        getrandom::getrandom(&mut mask)
            .map_err(|_| std::io::Error::other("csprng unavailable"))?;

        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }

    fn read_frame(&mut self) -> std::io::Result<(bool, u8, Vec<u8>)> {
        let mut hdr = [0u8; 2];
        self.read_exact_bytes(&mut hdr)?;
        let fin = (hdr[0] & 0x80) != 0;
        let opcode = hdr[0] & 0x0f;
        let masked = (hdr[1] & 0x80) != 0;
        let len_code = hdr[1] & 0x7f;

        let payload_len: usize = match len_code {
            0..=125 => usize::from(len_code),
            126 => {
                let mut ext = [0u8; 2];
                self.read_exact_bytes(&mut ext)?;
                usize::from(u16::from_be_bytes(ext))
            }
            127 => {
                let mut ext = [0u8; 8];
                self.read_exact_bytes(&mut ext)?;
                let v = u64::from_be_bytes(ext);
                usize::try_from(v).map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "ws frame too large")
                })?
            }
            _ => unreachable!(),
        };

        if payload_len > MAX_WS_MESSAGE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "ws payload cap exceeded",
            ));
        }

        let mask = if masked {
            let mut m = [0u8; 4];
            self.read_exact_bytes(&mut m)?;
            Some(m)
        } else {
            None
        };

        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            self.read_exact_bytes(&mut payload)?;
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }
        }
        Ok((fin, opcode, payload))
    }
}

/// Evaluates a JavaScript expression on a loopback CDP target via short-lived WebSocket
/// and returns `result.result.value` if present.
pub fn evaluate_cdp(ws_url: &str, expression: &str, timeout_ms: u64) -> Option<Value> {
    let parsed = parse_loopback_ws_url(ws_url)?;
    let timeout = Duration::from_millis(timeout_ms.max(400));

    let mut stream = TcpStream::connect_timeout(&parsed.addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let _ = stream.set_nodelay(true);

    let mut key_bytes = [0u8; 16];
    getrandom::getrandom(&mut key_bytes).ok()?;
    let ws_key = base64_encode(&key_bytes);

    let handshake = format!(
        "GET {} HTTP/1.1\r\n\
         Host: {}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n",
        parsed.path, parsed.host_header, ws_key
    );
    stream.write_all(handshake.as_bytes()).ok()?;

    let mut hdr_buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        hdr_buf.extend_from_slice(&tmp[..n]);
        if let Some(idx) = find_header_end(&hdr_buf) {
            break idx;
        }
        if hdr_buf.len() > 16 * 1024 {
            return None;
        }
    };

    let status_line = std::str::from_utf8(&hdr_buf[..header_end])
        .ok()?
        .lines()
        .next()
        .unwrap_or("");
    if !status_line.contains(" 101") {
        return None;
    }

    let leftover = hdr_buf[header_end + 4..].to_vec();
    let mut ws = BufferedStream::new(stream, leftover);

    let req = json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": true
        }
    });
    let req_bytes = serde_json::to_vec(&req).ok()?;
    ws.write_masked_frame(0x1, &req_bytes).ok()?;

    let mut frag_buf = Vec::new();
    let mut result_val: Option<Value> = None;

    for _ in 0..64 {
        let (fin, opcode, payload) = match ws.read_frame() {
            Ok(f) => f,
            Err(_) => break,
        };
        match opcode {
            0x1 => {
                // Text frame (may be fragmented)
                frag_buf.clear();
                frag_buf.extend_from_slice(&payload);
                if fin {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&frag_buf) {
                        if msg.get("id").and_then(Value::as_i64) == Some(1) {
                            result_val = msg
                                .get("result")
                                .and_then(|r| r.get("result"))
                                .and_then(|r| r.get("value"))
                                .cloned();
                            break;
                        }
                    }
                    frag_buf.clear();
                }
            }
            0x0 => {
                // Continuation frame
                if frag_buf.len() + payload.len() > MAX_WS_MESSAGE_BYTES {
                    break;
                }
                frag_buf.extend_from_slice(&payload);
                if fin {
                    if let Ok(msg) = serde_json::from_slice::<Value>(&frag_buf) {
                        if msg.get("id").and_then(Value::as_i64) == Some(1) {
                            result_val = msg
                                .get("result")
                                .and_then(|r| r.get("result"))
                                .and_then(|r| r.get("value"))
                                .cloned();
                            break;
                        }
                    }
                    frag_buf.clear();
                }
            }
            0x9 => {
                // Ping -> Pong
                let _ = ws.write_masked_frame(0xA, &payload);
            }
            0x8 => {
                // Close
                break;
            }
            _ => {}
        }
    }

    let _ = ws.write_masked_frame(0x8, &[]);
    result_val
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn rejects_non_loopback_ws_urls() {
        assert!(parse_loopback_ws_url("ws://127.0.0.1:9222/devtools/page/1").is_some());
        assert!(parse_loopback_ws_url("ws://localhost:9222/devtools/page/1").is_some());
        assert!(parse_loopback_ws_url("ws://[::1]:9222/devtools/page/1").is_some());
        assert!(parse_loopback_ws_url("ws://example.com:9222/devtools/page/1").is_none());
        assert!(parse_loopback_ws_url("wss://127.0.0.1:9222/devtools/page/1").is_none());
    }

    #[test]
    fn decodes_http_chunked_encoding() {
        let raw = b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(raw), b"Wikipedia");
    }

    #[test]
    fn roundtrips_evaluate_cdp_with_extended_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock ws");
        let port = listener.local_addr().expect("local addr").port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let hdr_end = loop {
                let n = sock.read(&mut tmp).expect("read handshake");
                req_buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = find_header_end(&req_buf) {
                    break i;
                }
            };
            assert!(String::from_utf8_lossy(&req_buf[..hdr_end]).contains("Upgrade: websocket"));
            sock.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .expect("write 101");

            // Read masked client frame
            let mut bs = BufferedStream::new(sock, req_buf[hdr_end + 4..].to_vec());
            let (fin, opcode, payload) = bs.read_frame().expect("read client frame");
            assert!(fin);
            assert_eq!(opcode, 0x1);
            let req_json: Value = serde_json::from_slice(&payload).expect("client json");
            assert_eq!(req_json["id"], 1);
            assert_eq!(req_json["method"], "Runtime.evaluate");

            // Send > 126 byte unmasked server frame to test 16-bit extended payload decoding
            let padding = "x".repeat(200);
            let resp = json!({
                "id": 1,
                "result": {
                    "result": {
                        "type": "object",
                        "value": { "status": "mounted", "pad": padding }
                    }
                }
            });
            let resp_bytes = serde_json::to_vec(&resp).expect("resp bytes");
            assert!(resp_bytes.len() > 126);
            let mut frame = Vec::with_capacity(4 + resp_bytes.len());
            frame.push(0x81);
            frame.push(126);
            frame.extend_from_slice(&(resp_bytes.len() as u16).to_be_bytes());
            frame.extend_from_slice(&resp_bytes);
            bs.stream.write_all(&frame).expect("write server frame");
        });

        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/test");
        let val = evaluate_cdp(&ws_url, "({status:'mounted'})", 2000).expect("cdp value");
        assert_eq!(val["status"], "mounted");
        assert_eq!(val["pad"].as_str().expect("pad").len(), 200);
        server.join().expect("server thread");
    }
}
