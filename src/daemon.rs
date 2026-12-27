//! Zero-patch CDP window injector & loopback HTTP RPC bridge for Smart Context Menu.
//!
//! - Embeds `src/injected_menu.js` at compile time (`include_str!`).
//! - Serves a strict loopback-only (`127.0.0.1:0`), 256-bit CSPRNG token-authenticated `/rpc`
//!   endpoint with constant-time token verification and Origin/Host allowlisting.
//! - Uses a PID lease file in `std::env::temp_dir()` so multiple host instances never double-inject.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::cdp_ws::{evaluate_cdp, fetch_local_json_list};
use crate::os_actions::{
    discover_installed_apps, hash_target_file, home_dir, open_external_url, open_terminal_at_path,
    open_with_default_app, open_with_specific_app, read_clipboard_native, reveal_in_file_manager,
    stat_target_file, write_clipboard_native,
};

const INJECTED_MENU_JS: &str = include_str!("injected_menu.js");
const MENU_BUNDLE_VERSION: &str = env!("CARGO_PKG_VERSION");
const FAST_SYNC_INTERVAL_MS: u64 = 2500;
const IDLE_SYNC_INTERVAL_MS: u64 = 10_000;
const LEASE_TTL_MS: u64 = 28_000;
const LEASE_RENEW_INTERVAL_MS: u64 = 9_000;
const MAX_RPC_BODY_BYTES: usize = 256 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug)]
struct HostEnvCache {
    gemini_dir: PathBuf,
    devtools_port_file: Option<PathBuf>,
    user_data_dir: Option<PathBuf>,
}

static HOST_ENV_CACHE: OnceLock<HostEnvCache> = OnceLock::new();

fn build_host_env_cache() -> HostEnvCache {
    let gemini_dir = std::env::var("ANTIGRAVITY_GEMINI_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".gemini"));
    let devtools_port_file = std::env::var_os("ANTIGRAVITY_DEVTOOLS_PORT_FILE")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let user_data_dir = std::env::var_os("ANTIGRAVITY_USER_DATA_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    HostEnvCache {
        gemini_dir,
        devtools_port_file,
        user_data_dir,
    }
}

/// Captures Antigravity directory env hints before `os_actions::scrub_current_process_env` runs.
pub fn init_host_env_cache() {
    let _ = HOST_ENV_CACHE.get_or_init(build_host_env_cache);
}

fn host_env() -> &'static HostEnvCache {
    HOST_ENV_CACHE.get_or_init(build_host_env_cache)
}

pub fn cached_gemini_base_dir() -> PathBuf {
    host_env().gemini_dir.clone()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn generate_hex_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // Fallback entropy only if OS CSPRNG unexpectedly errors (virtually impossible on modern OSes).
        let seed = now_ms() ^ u64::from(std::process::id()).rotate_left(17);
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = seed.rotate_left((i as u32) * 5) as u8;
        }
    }
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn fnv1a_64_hex12(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in input.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")[..12].to_string()
}

fn resolve_lease_file_path() -> PathBuf {
    let gemini_base = cached_gemini_base_dir()
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let hash = fnv1a_64_hex12(&gemini_base);
    std::env::temp_dir().join(format!("agy-smart-context-menu-lease-{hash}.json"))
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
        fn GetExitCodeProcess(handle: isize, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    let Ok(pid_i32) = i32::try_from(pid) else {
        return false;
    };
    let rc = unsafe { kill(pid_i32, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(1) // EPERM
}

fn read_lease(path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn try_acquire_or_renew_lease(path: &Path, bridge_port: u16, last_write_ms: &mut u64) -> bool {
    let my_pid = std::process::id();
    let now = now_ms();
    let mut is_already_owner = false;
    if let Some(cur) = read_lease(path) {
        let other_pid = cur.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
        let updated = cur.get("updatedAtMs").and_then(Value::as_u64).unwrap_or(0);
        if other_pid == my_pid {
            is_already_owner = true;
        } else if other_pid != 0
            && now.saturating_sub(updated) < LEASE_TTL_MS
            && is_pid_alive(other_pid)
        {
            return false;
        }
    }
    if is_already_owner && *last_write_ms != 0 && now.saturating_sub(*last_write_ms) < LEASE_RENEW_INTERVAL_MS {
        return true;
    }
    let content = json!({
        "pid": my_pid,
        "bridgePort": bridge_port,
        "updatedAtMs": now
    })
    .to_string();
    if std::fs::write(path, content).is_ok() {
        *last_write_ms = now;
    }
    true
}

fn release_lease(path: &Path) {
    let my_pid = std::process::id();
    if let Some(cur) = read_lease(path) {
        if cur.get("pid").and_then(Value::as_u64) == Some(u64::from(my_pid)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn devtools_active_port_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };

    let env_cache = host_env();
    if let Some(ref explicit) = env_cache.devtools_port_file {
        push_unique(explicit.clone());
    }
    if let Some(ref user_data) = env_cache.user_data_dir {
        push_unique(user_data.join("DevToolsActivePort"));
    }

    let home = home_dir();
    #[cfg(windows)]
    {
        let app_data = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        push_unique(app_data.join("Antigravity").join("DevToolsActivePort"));
        push_unique(local_app_data.join("Antigravity").join("DevToolsActivePort"));
        push_unique(app_data.join("Antigravity IDE").join("DevToolsActivePort"));
        push_unique(local_app_data.join("Antigravity IDE").join("DevToolsActivePort"));
    }

    #[cfg(target_os = "macos")]
    {
        let sup = home.join("Library").join("Application Support");
        push_unique(sup.join("Antigravity").join("DevToolsActivePort"));
        push_unique(sup.join("Antigravity Desktop").join("DevToolsActivePort"));
        push_unique(sup.join("Antigravity IDE").join("DevToolsActivePort"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let cfg = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        push_unique(cfg.join("Antigravity").join("DevToolsActivePort"));
        push_unique(cfg.join("antigravity").join("DevToolsActivePort"));
        push_unique(cfg.join("Antigravity IDE").join("DevToolsActivePort"));
    }

    out
}

fn discover_active_cdp_ports() -> Vec<u16> {
    let mut ports = HashSet::new();
    for file in devtools_active_port_files() {
        let Ok(raw) = std::fs::read_to_string(&file) else {
            continue;
        };
        let first = raw.lines().next().unwrap_or("").trim();
        if let Ok(port) = first.parse::<u16>() {
            if port > 0 {
                ports.insert(port);
            }
        }
    }
    ports.into_iter().collect()
}

fn is_loopback_prefix(s: &str, schemes: &[&str]) -> bool {
    let lower = s.to_ascii_lowercase();
    for scheme in schemes {
        if let Some(rest) = lower.strip_prefix(scheme) {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            if let Some(after_bracket) = authority.strip_prefix('[') {
                if let Some((host, tail)) = after_bracket.split_once(']') {
                    if host == "::1" && tail.starts_with(':') && tail[1..].parse::<u16>().is_ok() {
                        return true;
                    }
                }
            } else if let Some((host, port_s)) = authority.rsplit_once(':') {
                if (host == "127.0.0.1" || host == "localhost") && port_s.parse::<u16>().is_ok() {
                    return true;
                }
            }
        }
    }
    false
}

fn has_conversation_uuid_route(url: &str) -> bool {
    let Some(idx) = url.to_ascii_lowercase().find("/c/") else {
        return false;
    };
    let tail = &url[idx + 3..];
    if tail.len() < 36 {
        return false;
    }
    let id = &tail[..36];
    let bytes = id.as_bytes();
    bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

pub fn is_eligible_target(target: &Value) -> bool {
    let Some(obj) = target.as_object() else {
        return false;
    };
    let ws_url = obj
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let url = obj.get("url").and_then(Value::as_str).unwrap_or("").trim();
    let t_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    if ws_url.is_empty() || url.is_empty() || !is_loopback_prefix(ws_url, &["ws://"]) {
        return false;
    }
    let url_lower = url.to_ascii_lowercase();
    if url_lower.starts_with("devtools://")
        || url_lower.starts_with("plugin://swarm--")
        || url_lower.contains("sharedprocess.html")
    {
        return false;
    }

    if t_type == "page" {
        if url_lower.starts_with("vscode-file://vscode-app/")
            && (url_lower.contains("/workbench.html")
                || url_lower.contains("/workbench.esm.html")
                || url_lower.contains("/workbench-jetski-agent.html"))
        {
            return true;
        }
        if is_loopback_prefix(url, &["https://"]) {
            return true;
        }
        if is_loopback_prefix(url, &["http://"]) {
            let title_lower = obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if title_lower.contains("antigravity")
                || title_lower.contains("[ssh:")
                || has_conversation_uuid_route(url)
            {
                return true;
            }
        }
        return false;
    }

    if t_type == "iframe" || t_type == "webview" {
        if !is_loopback_prefix(url, &["http://", "https://"]) {
            return false;
        }
        if url_lower.contains("extensionview=")
            || url_lower.contains("extensionvariant=")
            || has_conversation_uuid_route(url)
        {
            return true;
        }
    }

    false
}

pub fn is_allowed_origin(origin: &str) -> bool {
    let text = origin.trim();
    if text.eq_ignore_ascii_case("vscode-file://vscode-app") {
        return true;
    }
    if is_loopback_prefix(text, &["http://", "https://"]) {
        // Ensure there is no path component after authority
        let after_scheme = text.split_once("://").map(|(_, r)| r).unwrap_or("");
        return !after_scheme.contains('/');
    }
    false
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || bb.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn dispatch_rpc_action(action: &str, payload: &Value) -> Value {
    let get_str = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or("");
    let get_u32 = |k: &str| payload.get(k).and_then(Value::as_u64).unwrap_or(0) as u32;

    match action {
        "reveal_file" => reveal_in_file_manager(get_str("path")),
        "open_default" => open_with_default_app(get_str("path")),
        "open_with" => open_with_specific_app(get_str("path"), get_str("appId"), get_u32("line")),
        "open_terminal" => open_terminal_at_path(get_str("path")),
        "open_url" => open_external_url(get_str("url")),
        "stat_file" => stat_target_file(get_str("path")),
        "hash_file" => hash_target_file(get_str("path"), get_str("algo")),
        "write_clipboard" => write_clipboard_native(get_str("text")),
        "read_clipboard" => read_clipboard_native(),
        _ => json!({ "ok": false, "message": format!("未知操作: {action}") }),
    }
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) {
    let mut buf = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        buf.push_str(&format!("{k}: {v}\r\n"));
    }
    buf.push_str("\r\n");
    let _ = stream.write_all(buf.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn handle_rpc_connection(mut stream: TcpStream, bridge_port: u16, token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(2000)));

    let mut raw = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                raw.extend_from_slice(&tmp[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                if raw.len() > MAX_HTTP_HEADER_BYTES {
                    write_http_response(
                        &mut stream,
                        431,
                        "Request Header Fields Too Large",
                        &[("Content-Type", "application/json")],
                        br#"{"ok":false,"error":"Headers too large"}"#,
                    );
                    return;
                }
            }
        }
    };

    let header_text = match std::str::from_utf8(&raw[..header_end]) {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut lines = header_text.lines();
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    let mut origin = String::new();
    let mut host = String::new();
    let mut req_token = String::new();
    let mut content_length: usize = 0;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            match kl.as_str() {
                "origin" => origin = vt.to_string(),
                "host" => host = vt.to_ascii_lowercase(),
                "x-agy-ctx-token" => req_token = vt.to_string(),
                "content-length" => content_length = vt.parse().unwrap_or(0),
                _ => {}
            }
        }
    }

    if !is_allowed_origin(&origin) {
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            &[("Content-Type", "application/json")],
            br#"{"ok":false,"error":"Forbidden origin"}"#,
        );
        return;
    }

    if !host.is_empty()
        && host != format!("127.0.0.1:{bridge_port}")
        && host != format!("localhost:{bridge_port}")
        && host != format!("[::1]:{bridge_port}")
    {
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            &[("Content-Type", "application/json")],
            br#"{"ok":false,"error":"Forbidden host"}"#,
        );
        return;
    }

    let cors_headers = [
        ("Access-Control-Allow-Origin", origin.as_str()),
        ("Access-Control-Allow-Methods", "POST, OPTIONS"),
        (
            "Access-Control-Allow-Headers",
            "Content-Type, X-Agy-Ctx-Token",
        ),
        ("Access-Control-Allow-Private-Network", "true"),
        ("Cache-Control", "no-store"),
    ];

    if method == "OPTIONS" {
        write_http_response(&mut stream, 204, "No Content", &cors_headers, b"");
        return;
    }

    if method != "POST" || path != "/rpc" {
        let mut hdrs = cors_headers.to_vec();
        hdrs.push(("Content-Type", "application/json"));
        write_http_response(
            &mut stream,
            404,
            "Not Found",
            &hdrs,
            br#"{"ok":false,"error":"Not found"}"#,
        );
        return;
    }

    if !constant_time_eq(&req_token, token) {
        let mut hdrs = cors_headers.to_vec();
        hdrs.push(("Content-Type", "application/json"));
        write_http_response(
            &mut stream,
            403,
            "Forbidden",
            &hdrs,
            br#"{"ok":false,"error":"Invalid token"}"#,
        );
        return;
    }

    if content_length > MAX_RPC_BODY_BYTES {
        let mut hdrs = cors_headers.to_vec();
        hdrs.push(("Content-Type", "application/json"));
        write_http_response(
            &mut stream,
            413,
            "Payload Too Large",
            &hdrs,
            br#"{"ok":false,"error":"Payload too large"}"#,
        );
        return;
    }

    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_length {
        let need = content_length - body.len();
        let mut chunk = vec![0u8; need.min(4096)];
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
        }
    }
    body.truncate(content_length);

    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            let mut hdrs = cors_headers.to_vec();
            hdrs.push(("Content-Type", "application/json"));
            write_http_response(
                &mut stream,
                400,
                "Bad Request",
                &hdrs,
                br#"{"ok":false,"error":"Invalid JSON"}"#,
            );
            return;
        }
    };

    let action = parsed.get("action").and_then(Value::as_str).unwrap_or("");
    let result = dispatch_rpc_action(action, &parsed);
    let resp_bytes = result.to_string().into_bytes();
    let mut hdrs = cors_headers.to_vec();
    hdrs.push(("Content-Type", "application/json; charset=utf-8"));
    write_http_response(&mut stream, 200, "OK", &hdrs, &resp_bytes);
}

fn build_runtime_config(bridge_port: u16, token: &str) -> Value {
    let apps = discover_installed_apps();
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };

    let win_env = if cfg!(windows) {
        let mut m = Map::new();
        for key in [
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "ProgramFiles",
            "SystemRoot",
        ] {
            let val = std::env::var(key).unwrap_or_default();
            m.insert(key.to_ascii_uppercase(), Value::String(val));
        }
        Value::Object(m)
    } else {
        Value::Null
    };

    let terminal_label = apps
        .terminal
        .as_ref()
        .map(|t| t.label.as_str())
        .unwrap_or("");

    json!({
        "version": MENU_BUNDLE_VERSION,
        "port": bridge_port,
        "token": token,
        "platform": platform,
        "homeDir": home_dir().to_string_lossy(),
        "winEnv": win_env,
        "editors": apps.editors,
        "terminalLabel": terminal_label
    })
}

fn build_bootstrap_expr(cfg: &Value) -> String {
    format!("(() => {{\n{INJECTED_MENU_JS}\nreturn injectedMain({cfg});\n}})()")
}

fn build_dispose_expr() -> &'static str {
    "(() => { \
      const inst = window.__AGY_SMART_CTX_MENU__; \
      if (inst && typeof inst.dispose === 'function') { inst.dispose(); return true; } \
      const el = document.getElementById('agy-smart-context-menu-host'); \
      if (el && el.remove) el.remove(); \
      return false; \
    })()"
}

fn collect_eligible_targets() -> Vec<Value> {
    let ports = discover_active_cdp_ports();
    let mut out = Vec::new();
    let mut seen_ws = HashSet::new();
    for port in ports {
        for target in fetch_local_json_list(port, 1200) {
            if !is_eligible_target(&target) {
                continue;
            }
            if let Some(ws) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) {
                if seen_ws.insert(ws.to_string()) {
                    out.push(target);
                }
            }
        }
    }
    out
}

#[derive(Default)]
struct SyncOutcome {
    freshly_mounted: bool,
    had_pending_rpc: bool,
}

fn sync_single_target(target: &Value, cfg: &Value) -> SyncOutcome {
    let Some(ws_url) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) else {
        return SyncOutcome::default();
    };
    let ver_json = serde_json::to_string(MENU_BUNDLE_VERSION).unwrap_or_else(|_| "\"1.0.3\"".to_string());
    let probe_expr = format!(
        "(() => {{ \
          const inst = window.__AGY_SMART_CTX_MENU__; \
          if (!inst || inst.version !== {ver_json}) return {{ mounted: false }}; \
          inst.updateConfig({cfg}); \
          return {{ mounted: true, pendingRpc: inst.drainQueue() }}; \
        }})()"
    );

    let mut res = evaluate_cdp(ws_url, &probe_expr, 1500);
    let is_mounted = res
        .as_ref()
        .and_then(|v| v.get("mounted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if !is_mounted {
        let bootstrap = build_bootstrap_expr(cfg);
        res = evaluate_cdp(ws_url, &bootstrap, 3000);
    }

    let pending = res
        .as_ref()
        .and_then(|v| v.get("pendingRpc"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let had_pending_rpc = !pending.is_empty();
    if had_pending_rpc {
        let mut responses = Vec::with_capacity(pending.len());
        for item in pending {
            let id = item.get("id").cloned().unwrap_or(Value::Null);
            let action = item.get("action").and_then(Value::as_str).unwrap_or("");
            let payload = item.get("payload").cloned().unwrap_or_else(|| json!({}));
            let result = dispatch_rpc_action(action, &payload);
            responses.push(json!({ "id": id, "result": result }));
        }
        let deliver_expr = format!(
            "window.__AGY_SMART_CTX_MENU__?.deliverResponses?.({})",
            Value::Array(responses)
        );
        let _ = evaluate_cdp(ws_url, &deliver_expr, 1500);
    }

    SyncOutcome {
        freshly_mounted: !is_mounted,
        had_pending_rpc,
    }
}

pub struct DaemonHandle {
    stopping: Arc<(Mutex<bool>, Condvar)>,
    accept_stop: Arc<AtomicBool>,
    lease_path: PathBuf,
    bridge_port: u16,
    sync_thread: Option<JoinHandle<()>>,
    http_thread: Option<JoinHandle<()>>,
}

impl DaemonHandle {
    pub fn start() -> std::io::Result<Self> {
        init_host_env_cache();
        let token = generate_hex_token();
        let lease_path = resolve_lease_file_path();

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let bridge_port = listener.local_addr()?.port();

        // Pure blocking accept(): 0 CPU wakeups while idle, 0ms accept latency on right-click.
        let accept_stop = Arc::new(AtomicBool::new(false));
        let accept_stop_t = Arc::clone(&accept_stop);
        let token_t = token.clone();
        let http_thread = thread::Builder::new()
            .name("ctx-rpc-http".to_string())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if accept_stop_t.load(Ordering::SeqCst) {
                        break;
                    }
                    match incoming {
                        Ok(stream) => {
                            let tok = token_t.clone();
                            thread::spawn(move || handle_rpc_connection(stream, bridge_port, &tok));
                        }
                        Err(_) => {
                            if accept_stop_t.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(80));
                        }
                    }
                }
            })?;

        let stopping = Arc::new((Mutex::new(false), Condvar::new()));
        let stopping_t = Arc::clone(&stopping);
        let lease_t = lease_path.clone();
        let token_sync = token;
        let sync_thread = thread::Builder::new()
            .name("ctx-cdp-sync".to_string())
            .spawn(move || {
                let (lock, cvar) = &*stopping_t;
                let mut last_lease_write_ms = 0u64;
                let mut stable_ticks: u32 = 0;
                let mut last_target_count: usize = 0;

                loop {
                    let mut fast_needed = true;
                    if try_acquire_or_renew_lease(&lease_t, bridge_port, &mut last_lease_write_ms) {
                        let targets = collect_eligible_targets();
                        let count_changed = targets.len() != last_target_count;
                        last_target_count = targets.len();
                        if !targets.is_empty() {
                            let cfg = build_runtime_config(bridge_port, &token_sync);
                            let mut any_fresh = false;
                            let mut any_pending = false;
                            for target in &targets {
                                if *lock.lock().unwrap_or_else(|e| e.into_inner()) {
                                    break;
                                }
                                let outcome = sync_single_target(target, &cfg);
                                any_fresh |= outcome.freshly_mounted;
                                any_pending |= outcome.had_pending_rpc;
                            }
                            if !any_fresh && !any_pending && !count_changed {
                                stable_ticks = stable_ticks.saturating_add(1);
                                fast_needed = stable_ticks < 2;
                            } else {
                                stable_ticks = 0;
                            }
                        } else {
                            stable_ticks = 0;
                        }
                    }

                    let wait_ms = if fast_needed {
                        FAST_SYNC_INTERVAL_MS
                    } else {
                        IDLE_SYNC_INTERVAL_MS
                    };
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if *guard {
                        break;
                    }
                    let (next_guard, _) = cvar
                        .wait_timeout(guard, Duration::from_millis(wait_ms))
                        .unwrap_or_else(|e| e.into_inner());
                    if *next_guard {
                        break;
                    }
                }
            })?;

        Ok(Self {
            stopping,
            accept_stop,
            lease_path,
            bridge_port,
            sync_thread: Some(sync_thread),
            http_thread: Some(http_thread),
        })
    }

    pub fn stop(mut self, dispose_windows: bool) {
        self.accept_stop.store(true, Ordering::SeqCst);
        // Unblock the sleeping `listener.accept()` call immediately via loopback self-connect.
        let wake_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.bridge_port);
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(150));

        {
            let (lock, cvar) = &*self.stopping;
            let mut flag = lock.lock().unwrap_or_else(|e| e.into_inner());
            *flag = true;
            cvar.notify_all();
        }
        if let Some(t) = self.sync_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.http_thread.take() {
            let _ = t.join();
        }

        let is_leader = read_lease(&self.lease_path)
            .and_then(|v| v.get("pid").and_then(Value::as_u64))
            .is_none_or(|p| p == u64::from(std::process::id()));

        if dispose_windows && is_leader {
            let dispose_expr = build_dispose_expr();
            for target in collect_eligible_targets() {
                if let Some(ws) = target.get("webSocketDebuggerUrl").and_then(Value::as_str) {
                    let _ = evaluate_cdp(ws, dispose_expr, 800);
                }
            }
        }

        release_lease(&self.lease_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_eligible_targets_accurately() {
        let desktop = json!({
            "type": "page",
            "url": "https://127.0.0.1:41234/c/11111111-1111-4111-8111-111111111111",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/1"
        });
        assert!(is_eligible_target(&desktop));

        let ide = json!({
            "type": "page",
            "url": "vscode-file://vscode-app/out/vs/code/electron-sandbox/workbench/workbench.html",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/2"
        });
        assert!(is_eligible_target(&ide));

        let ide_iframe = json!({
            "type": "iframe",
            "url": "http://127.0.0.1:42000/c/11111111-1111-4111-8111-111111111111?extensionView=true",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/3"
        });
        assert!(is_eligible_target(&ide_iframe));

        let devtools = json!({
            "type": "page",
            "url": "devtools://devtools/bundled/inspector.html",
            "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/page/4"
        });
        assert!(!is_eligible_target(&devtools));

        let remote_ws = json!({
            "type": "page",
            "url": "https://127.0.0.1:41234/",
            "webSocketDebuggerUrl": "ws://attacker.example:9222/devtools/page/5"
        });
        assert!(!is_eligible_target(&remote_ws));
    }

    #[test]
    fn enforces_origin_allowlist_and_constant_time_token() {
        assert!(is_allowed_origin("https://127.0.0.1:41234"));
        assert!(is_allowed_origin("http://localhost:5000"));
        assert!(is_allowed_origin("https://[::1]:8080"));
        assert!(is_allowed_origin("vscode-file://vscode-app"));
        assert!(!is_allowed_origin("https://evil.example"));
        assert!(!is_allowed_origin("https://127.0.0.1:41234/path"));

        assert!(constant_time_eq("abc123", "abc123"));
        assert!(!constant_time_eq("abc123", "abc124"));
        assert!(!constant_time_eq("", ""));
    }

    #[test]
    fn rpc_http_handler_checks_auth_properly() {
        let run_case = |req: String| -> String {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let token = "0123456789abcdef".repeat(4);
            let tok_srv = token.clone();
            let srv = thread::spawn(move || {
                let (sock, _) = listener.accept().expect("accept");
                handle_rpc_connection(sock, port, &tok_srv);
            });
            let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            let rendered = req
                .replace("{PORT}", &port.to_string())
                .replace("{TOKEN}", &token);
            client.write_all(rendered.as_bytes()).expect("write");
            let mut resp = String::new();
            client.read_to_string(&mut resp).expect("read");
            srv.join().expect("join");
            resp
        };

        let bad_origin = run_case(
            "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{}".to_string(),
        );
        assert!(bad_origin.starts_with("HTTP/1.1 403"));

        let bad_token = run_case(
            "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nOrigin: https://127.0.0.1:1234\r\nX-Agy-Ctx-Token: wrong\r\nContent-Length: 2\r\n\r\n{}".to_string(),
        );
        assert!(bad_token.starts_with("HTTP/1.1 403"));

        let ok_unknown_action = run_case(
            "POST /rpc HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nOrigin: https://127.0.0.1:1234\r\nX-Agy-Ctx-Token: {TOKEN}\r\nContent-Length: 19\r\n\r\n{\"action\":\"noop_x\"}".to_string(),
        );
        assert!(ok_unknown_action.starts_with("HTTP/1.1 200"));
        assert!(ok_unknown_action.contains("\"ok\":false"));
    }
}
