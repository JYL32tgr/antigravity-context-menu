//! Safe, zero-shell-injection OS actions for revealing files, launching default/specific
//! applications, opening a terminal at a target directory, opening external URLs, and
//! native clipboard read/write fallbacks.
//!
//! Always scrubs `ELECTRON_RUN_AS_NODE`, `NODE_OPTIONS`, and internal host environment
//! variables so external Electron GUI apps (VS Code, Cursor, Obsidian, etc.) never inherit
//! internal tokens or silently exit as headless Node.js processes.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct EditorInfo {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing)]
    pub exe: String,
    #[serde(rename = "supportsLine")]
    pub supports_line: String,
}

#[derive(Clone, Debug)]
pub struct TerminalInfo {
    #[cfg(windows)]
    pub id: String,
    pub label: String,
    #[cfg(not(target_os = "macos"))]
    pub exe: String,
}

#[derive(Clone, Debug)]
pub struct InstalledApps {
    pub editors: Vec<EditorInfo>,
    pub terminal: Option<TerminalInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetFileSpec {
    pub path: String,
    pub line: u32,
    pub col: u32,
    pub exists: bool,
    pub is_dir: bool,
}

const SCRUBBED_EXACT: &[&str] = &[
    "ELECTRON_RUN_AS_NODE",
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ELECTRON_FORCE_IS_PACKAGED",
    "NODE_OPTIONS",
    "NODE_REPL_EXTERNAL_MODULE",
];

const SCRUBBED_PREFIXES: &[&str] = &[
    "ANTIGRAVITY_",
    "CODEIUM_",
    "JETSKI_",
    "VSCODE_IPC_",
    "VSCODE_NLS_",
    "VSCODE_PID",
    "VSCODE_CWD",
    "VSCODE_HANDLES_UNCAUGHT_ERRORS",
];

fn should_scrub_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SCRUBBED_EXACT.contains(&upper.as_str())
        || SCRUBBED_PREFIXES.iter().any(|p| upper.starts_with(p))
}

pub fn build_clean_gui_env_from<I>(iter: I) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    iter.into_iter()
        .filter(|(k, _)| {
            let ks = k.to_string_lossy();
            !should_scrub_env_key(&ks)
        })
        .collect()
}

pub fn build_clean_gui_env() -> Vec<(OsString, OsString)> {
    build_clean_gui_env_from(std::env::vars_os())
}

/// Scrubs inherited sensitive/Electron host env vars from the current process while
/// single-threaded at startup, ensuring in-process Win32 `ShellExecuteW` children stay clean.
pub fn scrub_current_process_env() {
    let keys_to_remove: Vec<OsString> = std::env::vars_os()
        .map(|(k, _)| k)
        .filter(|k| should_scrub_env_key(&k.to_string_lossy()))
        .collect();
    for key in keys_to_remove {
        std::env::remove_var(key);
    }
}

/// Encodes UTF-8 text as a null-terminated UTF-16 buffer for Win32 APIs.
#[cfg(any(windows, test))]
fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a bounded UTF-16 slice up to the first null terminator.
#[cfg(any(windows, test))]
fn decode_utf16_nul_bounded(units: &[u16]) -> String {
    let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

#[cfg(windows)]
fn shell_execute_open(target: &str, working_dir: Option<&str>) -> bool {
    const SW_SHOWNORMAL: i32 = 1;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op_w = encode_utf16_nul("open");
    let file_w = encode_utf16_nul(target);
    let dir_w = working_dir.map(encode_utf16_nul);
    let dir_ptr = dir_w.as_ref().map_or(std::ptr::null(), Vec::as_ptr);

    let rc = unsafe { ShellExecuteW(0, op_w.as_ptr(), file_w.as_ptr(), std::ptr::null(), dir_ptr, SW_SHOWNORMAL) };
    rc > 32
}

#[cfg(windows)]
fn win32_open_clipboard_retry() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: isize) -> i32;
    }
    for attempt in 0..5 {
        if unsafe { OpenClipboard(0) } != 0 {
            return true;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    false
}

#[cfg(windows)]
fn win32_write_clipboard(text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    #[link(name = "user32")]
    extern "system" {
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
        fn GlobalFree(h_mem: isize) -> isize;
        fn GlobalLock(h_mem: isize) -> *mut u16;
        fn GlobalUnlock(h_mem: isize) -> i32;
    }

    if !win32_open_clipboard_retry() {
        return false;
    }

    let units = encode_utf16_nul(text);
    let byte_len = units.len() * std::mem::size_of::<u16>();
    let mut ok = false;
    unsafe {
        if EmptyClipboard() != 0 {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem != 0 {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
                    GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT, hmem) != 0 {
                        // Ownership transferred to Windows on success; do not GlobalFree.
                        ok = true;
                    } else {
                        GlobalFree(hmem);
                    }
                } else {
                    GlobalFree(hmem);
                }
            }
        }
        CloseClipboard();
    }
    ok
}

#[cfg(windows)]
fn win32_read_clipboard() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    #[link(name = "user32")]
    extern "system" {
        fn CloseClipboard() -> i32;
        fn GetClipboardData(u_format: u32) -> isize;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(h_mem: isize) -> *mut u16;
        fn GlobalUnlock(h_mem: isize) -> i32;
        fn GlobalSize(h_mem: isize) -> usize;
    }

    if !win32_open_clipboard_retry() {
        return None;
    }

    let mut out = None;
    unsafe {
        let hdata = GetClipboardData(CF_UNICODETEXT);
        if hdata != 0 {
            let size_bytes = GlobalSize(hdata);
            let max_units = size_bytes / std::mem::size_of::<u16>();
            let ptr = GlobalLock(hdata) as *const u16;
            if !ptr.is_null() && max_units > 0 {
                let slice = std::slice::from_raw_parts(ptr, max_units);
                out = Some(decode_utf16_nul_bounded(slice));
                GlobalUnlock(hdata);
            }
        }
        CloseClipboard();
    }
    out
}

/// Parses optional user-supplied custom tools from `~/.gemini/config/context-menu-apps.json`.
/// Schema: `{ "editors": [ { "id": "jadx", "label": "JADX GUI", "exe": "...", "supportsLine": "none|goto|npp|colon" } ] }`
fn parse_custom_editors_json(raw: &str) -> Vec<EditorInfo> {
    const MAX_CUSTOM_EDITORS: usize = 16;
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("editors").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for item in arr.iter().take(MAX_CUSTOM_EDITORS) {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let exe = item
            .get("exe")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if id.is_empty() || label.is_empty() || exe.is_empty() {
            continue;
        }
        let raw_line_mode = item
            .get("supportsLine")
            .and_then(Value::as_str)
            .unwrap_or("none")
            .trim()
            .to_ascii_lowercase();
        let supports_line = match raw_line_mode.as_str() {
            "goto" | "npp" | "colon" | "jetbrains" => raw_line_mode,
            _ => "none".to_string(),
        };
        out.push(EditorInfo {
            id: id.to_string(),
            label: label.to_string(),
            exe: exe.to_string(),
            supports_line,
        });
    }
    out
}

fn load_custom_editors(gemini_base: &Path) -> Vec<EditorInfo> {
    let cfg_path = gemini_base.join("config").join("context-menu-apps.json");
    let Ok(raw) = std::fs::read_to_string(cfg_path) else {
        return Vec::new();
    };
    parse_custom_editors_json(&raw)
        .into_iter()
        .filter(|e| Path::new(&e.exe).exists())
        .collect()
}

fn apply_clean_env(cmd: &mut Command, extra: &[(&str, &str)]) {
    cmd.env_clear();
    for (k, v) in build_clean_gui_env() {
        cmd.env(k, v);
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
}

pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("USERPROFILE") {
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
        let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
        let path = std::env::var("HOMEPATH").unwrap_or_default();
        if !drive.is_empty() && !path.is_empty() {
            return PathBuf::from(format!("{drive}{path}"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = std::env::var_os("HOME") {
            if !p.is_empty() {
                return PathBuf::from(p);
            }
        }
    }
    PathBuf::from(".")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        b'A'..=b'F' => Some(10 + b - b'A'),
        _ => None,
    }
}

/// Parses optional trailing `#L<line>[C<col>][-L<end>]` anchor.
fn strip_hash_line_anchor(s: &str) -> (&str, u32, u32) {
    if let Some(pos) = s.rfind("#L") {
        let tail = &s[pos + 2..];
        let mut chars = tail.chars().peekable();
        let mut line_digits = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() {
                line_digits.push(c);
                chars.next();
            } else {
                break;
            }
        }
        if !line_digits.is_empty() {
            let mut col = 0u32;
            if chars.peek() == Some(&'C') || chars.peek() == Some(&'c') {
                chars.next();
                let mut col_digits = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_ascii_digit() {
                        col_digits.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
                col = col_digits.parse().unwrap_or(0);
            }
            let rest: String = chars.collect();
            let valid_range = rest.is_empty()
                || (rest.starts_with('-')
                    && rest[1..]
                        .trim_start_matches(['L', 'l'])
                        .chars()
                        .all(|c| c.is_ascii_digit())
                    && rest.len() > 1);
            if valid_range {
                let line = line_digits.parse().unwrap_or(0);
                return (&s[..pos], line, col);
            }
        }
    }
    (s, 0, 0)
}

/// Parses optional trailing `:line[:col]` while preserving Windows drive letters like `C:\`.
fn strip_colon_line_suffix(s: &str, is_win: bool) -> (&str, u32, u32) {
    let min_prefix = if is_win { 3 } else { 1 };
    if let Some(idx1) = s.rfind(':') {
        let part1 = &s[idx1 + 1..];
        if !part1.is_empty() && part1.chars().all(|c| c.is_ascii_digit()) && idx1 > min_prefix {
            let before1 = &s[..idx1];
            if let Some(idx2) = before1.rfind(':') {
                let part2 = &before1[idx2 + 1..];
                if !part2.is_empty()
                    && part2.chars().all(|c| c.is_ascii_digit())
                    && idx2 > min_prefix
                {
                    let line = part2.parse().unwrap_or(0);
                    let col = part1.parse().unwrap_or(0);
                    return (&before1[..idx2], line, col);
                }
            }
            let line = part1.parse().unwrap_or(0);
            return (before1, line, 0);
        }
    }
    (s, 0, 0)
}

fn expand_win_env_vars(s: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch == '%' {
            let mut name = String::new();
            let mut closed = false;
            for (_, inner) in chars.by_ref() {
                if inner == '%' {
                    closed = true;
                    break;
                }
                name.push(inner);
            }
            if closed && !name.is_empty() {
                if let Some(val) = vars.get(&name.to_ascii_uppercase()) {
                    out.push_str(val);
                    continue;
                }
                out.push('%');
                out.push_str(&name);
                out.push('%');
            } else {
                out.push('%');
                out.push_str(&name);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn normalize_path_separators_win(raw: &str) -> String {
    let replaced = raw.replace('/', "\\");
    // Preserve leading UNC `\\`
    let is_unc = replaced.starts_with("\\\\");
    let mut parts = Vec::new();
    for seg in replaced.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." && parts.len() > 1 {
            parts.pop();
            continue;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return replaced;
    }
    if is_unc {
        format!("\\\\{}", parts.join("\\"))
    } else if parts.len() == 1 && parts[0].ends_with(':') {
        format!("{}\\", parts[0])
    } else {
        parts.join("\\")
    }
}

fn is_win_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with("\\\\")
}

/// Normalizes a file reference string into a native OS path plus optional 1-based line/col.
pub fn normalize_target_file_spec_for_platform(
    raw_input: &str,
    raw_line: u32,
    is_win: bool,
    home: &Path,
    env_map: &HashMap<String, String>,
) -> Option<TargetFileSpec> {
    let mut text = raw_input.trim();
    if text.is_empty() {
        return None;
    }

    // Strip matching outer quotes or backticks
    if (text.starts_with('"') && text.ends_with('"') && text.len() >= 2)
        || (text.starts_with('\'') && text.ends_with('\'') && text.len() >= 2)
        || (text.starts_with('`') && text.ends_with('`') && text.len() >= 2)
    {
        text = text[1..text.len() - 1].trim();
    }

    let mut line = raw_line;
    let mut col = 0u32;

    let (without_hash, h_line, h_col) = strip_hash_line_anchor(text);
    text = without_hash;
    if line == 0 && h_line > 0 {
        line = h_line;
    }
    if h_col > 0 {
        col = h_col;
    }

    let lower = text.to_ascii_lowercase();
    let owned: String = if lower.starts_with("file://") {
        let after_scheme = if lower.starts_with("file://localhost/") {
            &text["file://localhost/".len()..]
        } else {
            &text["file://".len()..]
        };
        let without_q = after_scheme.split('?').next().unwrap_or(after_scheme);
        let (path_part, q_hash) = match without_q.find('#') {
            Some(i) => (&without_q[..i], &without_q[i..]),
            None => (without_q, ""),
        };
        if line == 0 && q_hash.len() > 1 {
            let digits: String = q_hash[1..]
                .trim_start_matches(['L', 'l'])
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(v) = digits.parse::<u32>() {
                line = v;
            }
        }
        let mut decoded = percent_decode(path_part);
        if is_win {
            let trimmed = decoded.trim_start_matches('/');
            if trimmed.len() >= 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' {
                decoded = trimmed.to_string();
            } else if path_part.starts_with('/') {
                decoded = format!("//{trimmed}");
            }
        } else if !decoded.starts_with('/') {
            decoded = format!("/{decoded}");
        }
        decoded
    } else if lower.starts_with("vscode-file://vscode-app/")
        || lower.starts_with("https://file+.vscode-resource.vscode-cdn.net/")
    {
        let raw_after = if lower.starts_with("vscode-file://vscode-app/") {
            &text["vscode-file://vscode-app/".len()..]
        } else {
            &text["https://file+.vscode-resource.vscode-cdn.net/".len()..]
        };
        let without_q = raw_after.split(['?', '#']).next().unwrap_or(raw_after);
        let decoded = percent_decode(without_q);
        let trimmed = decoded.trim_start_matches('/');
        if is_win
            && trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
        {
            trimmed.to_string()
        } else {
            format!("/{}", trimmed)
        }
    } else if lower.starts_with("vscode://file/")
        || lower.starts_with("cursor://file/")
        || lower.starts_with("antigravity://file/")
    {
        let prefix_end = lower.find("://file/").map(|i| i + "://file/".len()).unwrap_or(0);
        let rest = percent_decode(text[prefix_end..].trim_start_matches('/'));
        let (no_line, l, c) = strip_colon_line_suffix(&rest, is_win);
        if line == 0 && l > 0 {
            line = l;
        }
        if col == 0 && c > 0 {
            col = c;
        }
        if is_win && no_line.len() >= 2 && no_line.as_bytes()[0].is_ascii_alphabetic() && no_line.as_bytes()[1] == b':' {
            no_line.to_string()
        } else {
            format!("/{}", no_line.trim_start_matches('/'))
        }
    } else {
        text.to_string()
    };

    let mut path_str = owned;

    // Expand leading `~`
    if path_str == "~" {
        path_str = home.to_string_lossy().into_owned();
    } else if let Some(rest) = path_str
        .strip_prefix("~/")
        .or_else(|| path_str.strip_prefix("~\\"))
    {
        let cleaned = rest.trim_start_matches(['/', '\\']);
        let base = home.to_string_lossy();
        if is_win {
            path_str = format!("{}\\{}", base.trim_end_matches(['/', '\\']), cleaned.replace('/', "\\"));
        } else {
            path_str = format!("{}/{}", base.trim_end_matches('/'), cleaned.replace('\\', "/"));
        }
    }

    // Expand Windows `%ENV_VAR%`
    if is_win && path_str.contains('%') {
        path_str = expand_win_env_vars(&path_str, env_map);
    }

    // Strip `:line[:col]` on non-URI paths
    let (stripped, s_line, s_col) = strip_colon_line_suffix(&path_str, is_win);
    if s_line > 0 {
        path_str = stripped.to_string();
        if line == 0 {
            line = s_line;
        }
        if col == 0 && s_col > 0 {
            col = s_col;
        }
    }

    if is_win {
        // Handle MSYS / Git-Bash `/c/Users/...` style paths when they exist
        let b = path_str.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
            let win_cand = format!(
                "{}:\\{}",
                (b[1] as char).to_ascii_uppercase(),
                path_str[3..].replace('/', "\\")
            );
            if Path::new(&win_cand).exists() {
                path_str = win_cand;
            }
        }
        if !is_win_absolute(&path_str) {
            return None;
        }
        path_str = normalize_path_separators_win(&path_str);
    } else {
        if !path_str.starts_with('/') {
            return None;
        }
        let mut segs: Vec<&str> = Vec::new();
        for seg in path_str.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                segs.pop();
            } else {
                segs.push(seg);
            }
        }
        path_str = format!("/{}", segs.join("/"));
    }

    let meta = std::fs::metadata(&path_str).ok();
    Some(TargetFileSpec {
        path: path_str,
        line,
        col,
        exists: meta.is_some(),
        is_dir: meta.is_some_and(|m| m.is_dir()),
    })
}

pub fn normalize_target_file_spec(raw_input: &str, raw_line: u32) -> Option<TargetFileSpec> {
    let env_map: HashMap<String, String> = std::env::vars()
        .map(|(k, v)| (k.to_ascii_uppercase(), v))
        .collect();
    normalize_target_file_spec_for_platform(
        raw_input,
        raw_line,
        cfg!(windows),
        &home_dir(),
        &env_map,
    )
}

fn find_nearest_existing_dir(path_str: &str) -> Option<PathBuf> {
    let mut cur = Path::new(path_str).parent()?;
    for _ in 0..24 {
        if cur.is_dir() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn is_launchable_file(path: &Path) -> bool {
    path.is_file() || std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir())
}

fn find_in_path(exe_name: &str) -> Option<String> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if is_launchable_file(&candidate) {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(windows)]
fn query_win32_app_path(exe_name: &str) -> Option<String> {
    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *const u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    let subkey = format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe_name}");
    let subkey_w = encode_utf16_nul(&subkey);

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut hkey: isize = 0;
        let rc = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 || hkey == 0 {
            continue;
        }
        let mut val_type: u32 = 0;
        let mut buf_u16 = vec![0u16; 1024];
        let mut byte_len: u32 = (buf_u16.len() * std::mem::size_of::<u16>()) as u32;
        let qrc = unsafe {
            RegQueryValueExW(
                hkey,
                std::ptr::null(),
                std::ptr::null(),
                &mut val_type,
                buf_u16.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if qrc == 0 && (val_type == REG_SZ || val_type == REG_EXPAND_SZ) && byte_len >= 2 {
            let units = (byte_len as usize) / std::mem::size_of::<u16>();
            let raw = decode_utf16_nul_bounded(&buf_u16[..units.min(buf_u16.len())]);
            let trimmed = raw.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                let expanded = if trimmed.contains('%') {
                    let env_map: HashMap<String, String> = std::env::vars()
                        .map(|(k, v)| (k.to_ascii_uppercase(), v))
                        .collect();
                    expand_win_env_vars(trimmed, &env_map)
                } else {
                    trimmed.to_string()
                };
                if is_launchable_file(Path::new(&expanded)) {
                    return Some(expanded);
                }
            }
        }
    }
    None
}

fn scan_installed_apps() -> InstalledApps {
    let mut editors = Vec::new();
    #[allow(unused_assignments)]
    let mut terminal: Option<TerminalInfo> = None;

    #[cfg(windows)]
    {
        let home = home_dir();
        let scoop_shims = home.join("scoop").join("shims");
        let local_app_data = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| home.join("AppData").join("Local").to_string_lossy().into_owned());
        let prog_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
        let prog_files_x86 =
            std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());

        let extra_roots: Vec<String> = ['C', 'D', 'E', 'F']
            .into_iter()
            .flat_map(|d| [format!("{d}:\\Program Files"), format!("{d}:\\Program Files (x86)")])
            .collect();

        let add_editor = |editors: &mut Vec<EditorInfo>,
                          id: &str,
                          label: &str,
                          supports_line: &str,
                          exe_names: &[&str],
                          rel_candidates: &[String]| {
            let direct_hit = rel_candidates
                .iter()
                .find(|p| is_launchable_file(Path::new(p)))
                .cloned();
            let reg_or_path_hit = direct_hit.or_else(|| {
                for &name in exe_names {
                    if let Some(reg_hit) = query_win32_app_path(name) {
                        return Some(reg_hit);
                    }
                    let shim = scoop_shims.join(name);
                    if is_launchable_file(&shim) {
                        return Some(shim.to_string_lossy().into_owned());
                    }
                    if let Some(path_hit) = find_in_path(name) {
                        return Some(path_hit);
                    }
                }
                None
            });
            if let Some(hit) = reg_or_path_hit {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe: hit,
                    supports_line: supports_line.to_string(),
                });
            }
        };

        let mut vscode_paths = vec![
            format!("{local_app_data}\\Programs\\Microsoft VS Code\\Code.exe"),
            format!("{prog_files}\\Microsoft VS Code\\Code.exe"),
        ];
        for r in &extra_roots {
            vscode_paths.push(format!("{r}\\Microsoft VS Code\\Code.exe"));
        }
        add_editor(&mut editors, "vscode", "VS Code", "goto", &["Code.exe"], &vscode_paths);

        let mut cursor_paths = vec![
            format!("{local_app_data}\\Programs\\cursor\\Cursor.exe"),
            format!("{prog_files}\\Cursor\\Cursor.exe"),
        ];
        for r in &extra_roots {
            cursor_paths.push(format!("{r}\\Cursor\\Cursor.exe"));
        }
        add_editor(&mut editors, "cursor", "Cursor", "goto", &["Cursor.exe"], &cursor_paths);

        add_editor(
            &mut editors,
            "pycharm",
            "PyCharm",
            "jetbrains",
            &["pycharm64.exe", "pycharm.exe"],
            &[],
        );
        add_editor(
            &mut editors,
            "idea",
            "IntelliJ IDEA",
            "jetbrains",
            &["idea64.exe", "idea.exe"],
            &[],
        );

        let mut npp_paths = vec![
            format!("{prog_files}\\Notepad++\\notepad++.exe"),
            format!("{prog_files_x86}\\Notepad++\\notepad++.exe"),
        ];
        for r in &extra_roots {
            npp_paths.push(format!("{r}\\Notepad++\\notepad++.exe"));
        }
        add_editor(&mut editors, "notepadpp", "Notepad++", "npp", &["notepad++.exe"], &npp_paths);

        let mut subl_paths = vec![
            format!("{prog_files}\\Sublime Text\\subl.exe"),
            format!("{prog_files}\\Sublime Text 3\\subl.exe"),
        ];
        for r in &extra_roots {
            subl_paths.push(format!("{r}\\Sublime Text\\subl.exe"));
        }
        add_editor(
            &mut editors,
            "sublime",
            "Sublime Text",
            "colon",
            &["subl.exe", "sublime_text.exe"],
            &subl_paths,
        );

        let mut winmerge_paths = vec![
            format!("{prog_files}\\WinMerge\\WinMergeU.exe"),
            format!("{prog_files_x86}\\WinMerge\\WinMergeU.exe"),
        ];
        for r in &extra_roots {
            winmerge_paths.push(format!("{r}\\WinMerge\\WinMergeU.exe"));
        }
        add_editor(&mut editors, "winmerge", "WinMerge", "none", &["WinMergeU.exe"], &winmerge_paths);

        let mut hxd_paths = vec![
            format!("{prog_files}\\HxD\\HxD.exe"),
            format!("{prog_files_x86}\\HxD\\HxD.exe"),
        ];
        for r in &extra_roots {
            hxd_paths.push(format!("{r}\\HxD\\HxD.exe"));
        }
        add_editor(&mut editors, "hxd", "HxD", "none", &["HxD.exe"], &hxd_paths);

        let mut sevenzip_paths = vec![
            format!("{prog_files}\\7-Zip\\7zFM.exe"),
            format!("{prog_files_x86}\\7-Zip\\7zFM.exe"),
        ];
        for r in &extra_roots {
            sevenzip_paths.push(format!("{r}\\7-Zip\\7zFM.exe"));
        }
        add_editor(&mut editors, "sevenzip", "7-Zip", "none", &["7zFM.exe"], &sevenzip_paths);

        let notepad_paths = vec![
            format!("{sys_root}\\system32\\notepad.exe"),
            format!("{sys_root}\\notepad.exe"),
        ];
        add_editor(&mut editors, "notepad", "记事本 (Notepad)", "none", &["notepad.exe"], &notepad_paths);

        let wt_path = format!("{local_app_data}\\Microsoft\\WindowsApps\\wt.exe");
        let pwsh_path = format!("{prog_files}\\PowerShell\\7\\pwsh.exe");
        let ps_path = format!("{sys_root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");

        terminal = if is_launchable_file(Path::new(&wt_path)) || find_in_path("wt.exe").is_some() {
            let exe = if is_launchable_file(Path::new(&wt_path)) {
                wt_path
            } else {
                find_in_path("wt.exe").unwrap_or_else(|| "wt.exe".to_string())
            };
            Some(TerminalInfo {
                id: "wt".to_string(),
                label: "Windows Terminal".to_string(),
                exe,
            })
        } else if is_launchable_file(Path::new(&pwsh_path))
            || query_win32_app_path("pwsh.exe").is_some()
            || find_in_path("pwsh.exe").is_some()
        {
            let exe = if is_launchable_file(Path::new(&pwsh_path)) {
                pwsh_path
            } else {
                query_win32_app_path("pwsh.exe")
                    .or_else(|| find_in_path("pwsh.exe"))
                    .unwrap_or_else(|| "pwsh.exe".to_string())
            };
            Some(TerminalInfo {
                id: "pwsh".to_string(),
                label: "PowerShell 7".to_string(),
                exe,
            })
        } else if is_launchable_file(Path::new(&ps_path)) {
            Some(TerminalInfo {
                id: "powershell".to_string(),
                label: "Windows PowerShell".to_string(),
                exe: ps_path,
            })
        } else {
            Some(TerminalInfo {
                id: "cmd".to_string(),
                label: "命令提示符 (CMD)".to_string(),
                exe: "cmd.exe".to_string(),
            })
        };
    }

    #[cfg(target_os = "macos")]
    {
        let mac_editors = [
            ("vscode", "VS Code", "goto", "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code", "code"),
            ("cursor", "Cursor", "goto", "/Applications/Cursor.app/Contents/Resources/app/bin/cursor", "cursor"),
            ("sublime", "Sublime Text", "colon", "/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl", "subl"),
            ("textedit", "TextEdit", "none", "/System/Applications/TextEdit.app", ""),
        ];
        for (id, label, line_mode, app_path, cli) in mac_editors {
            let hit = if Path::new(app_path).exists() {
                Some(app_path.to_string())
            } else if !cli.is_empty() {
                find_in_path(cli)
            } else {
                None
            };
            if let Some(exe) = hit {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe,
                    supports_line: line_mode.to_string(),
                });
            }
        }
        terminal = if Path::new("/Applications/iTerm.app").exists() {
            Some(TerminalInfo {
                label: "iTerm".to_string(),
            })
        } else {
            Some(TerminalInfo {
                label: "Terminal".to_string(),
            })
        };
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let linux_editors = [
            ("vscode", "VS Code", "goto", "code"),
            ("cursor", "Cursor", "goto", "cursor"),
            ("sublime", "Sublime Text", "colon", "subl"),
            ("gedit", "Text Editor", "none", "gedit"),
            ("kate", "Kate", "none", "kate"),
        ];
        for (id, label, line_mode, bin) in linux_editors {
            if let Some(exe) = find_in_path(bin) {
                editors.push(EditorInfo {
                    id: id.to_string(),
                    label: label.to_string(),
                    exe,
                    supports_line: line_mode.to_string(),
                });
            }
        }
        let terms = [
            ("x-terminal-emulator", "Terminal"),
            ("gnome-terminal", "GNOME Terminal"),
            ("konsole", "Konsole"),
            ("kitty", "Kitty"),
            ("alacritty", "Alacritty"),
        ];
        for (bin, label) in terms {
            if let Some(exe) = find_in_path(bin) {
                terminal = Some(TerminalInfo {
                    label: label.to_string(),
                    exe,
                });
                break;
            }
        }
    }

    let gemini_base = crate::daemon::cached_gemini_base_dir();
    for custom in load_custom_editors(&gemini_base) {
        if !editors.iter().any(|e| e.id == custom.id) {
            editors.push(custom);
        }
    }

    InstalledApps { editors, terminal }
}

pub fn discover_installed_apps() -> InstalledApps {
    static CACHE: OnceLock<Mutex<Option<(Instant, InstalledApps)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cache.lock() {
        if let Some((ts, ref apps)) = *guard {
            if ts.elapsed() < Duration::from_secs(60) {
                return apps.clone();
            }
        }
        let fresh = scan_installed_apps();
        *guard = Some((Instant::now(), fresh.clone()));
        return fresh;
    }
    scan_installed_apps()
}

fn spawn_detached<S: AsRef<OsStr>>(
    exe: S,
    args: &[OsString],
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
) -> bool {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    apply_clean_env(&mut cmd, extra_env);
    cmd.spawn().is_ok()
}

/// 1. Reveal a file or directory in the OS file manager.
pub fn reveal_in_file_manager(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };

    #[cfg(windows)]
    {
        if spec.exists {
            let arg = OsString::from(format!("/select,{}", spec.path));
            let ok = spawn_detached("explorer.exe", &[arg], None, &[]);
            return json!({ "ok": ok, "message": if ok { "已在资源管理器中定位" } else { "启动资源管理器失败" } });
        }
        if let Some(fallback) = find_nearest_existing_dir(&spec.path) {
            let ok = spawn_detached("explorer.exe", &[fallback.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": "目标不存在，已打开最近的上级目录" });
        }
        json!({ "ok": false, "message": "文件及上级目录均不存在" })
    }

    #[cfg(target_os = "macos")]
    {
        if spec.exists {
            let ok = spawn_detached(
                "open",
                &[OsString::from("-R"), OsString::from(&spec.path)],
                None,
                &[],
            );
            return json!({ "ok": ok, "message": if ok { "已在 Finder 中显示" } else { "打开 Finder 失败" } });
        }
        if let Some(fallback) = find_nearest_existing_dir(&spec.path) {
            let ok = spawn_detached("open", &[fallback.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": "目标不存在，已打开上级目录" });
        }
        json!({ "ok": false, "message": "路径不存在" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if spec.exists {
            if spec.is_dir {
                Some(PathBuf::from(&spec.path))
            } else {
                Path::new(&spec.path).parent().map(Path::to_path_buf)
            }
        } else {
            find_nearest_existing_dir(&spec.path)
        };
        if let Some(d) = dir {
            let ok = spawn_detached("xdg-open", &[d.into_os_string()], None, &[]);
            return json!({ "ok": ok, "message": if ok { "已打开所在目录" } else { "打开目录失败" } });
        }
        json!({ "ok": false, "message": "路径不存在" })
    }
}

/// 2. Open file/folder using OS default application.
pub fn open_with_default_app(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({ "ok": false, "message": "目标文件或文件夹不存在" });
    }

    #[cfg(windows)]
    {
        let ok = shell_execute_open(&spec.path, None);
        let msg = if spec.is_dir {
            if ok { "已打开文件夹" } else { "打开文件夹失败" }
        } else if ok {
            "已调用默认程序打开"
        } else {
            "启动失败"
        };
        json!({ "ok": ok, "message": msg })
    }

    #[cfg(target_os = "macos")]
    {
        let ok = spawn_detached("open", &[OsString::from(&spec.path)], None, &[]);
        json!({ "ok": ok, "message": "已调用默认程序打开" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let ok = spawn_detached("xdg-open", &[OsString::from(&spec.path)], None, &[]);
        json!({ "ok": ok, "message": "已调用默认程序打开" })
    }
}

/// 3. Open file using a specific discovered editor (with line jump) or Windows "Open With" dialog.
pub fn open_with_specific_app(raw_path: &str, app_id: &str, raw_line: u32) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, raw_line) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({ "ok": false, "message": "目标路径不存在" });
    }

    #[cfg(windows)]
    if app_id == "open_as_dialog" {
        if spec.is_dir {
            let ok = shell_execute_open(&spec.path, None);
            return json!({ "ok": ok, "message": "已打开文件夹" });
        }
        let ok = spawn_detached(
            "rundll32.exe",
            &[
                OsString::from("shell32.dll,OpenAs_RunDLL"),
                OsString::from(&spec.path),
            ],
            None,
            &[],
        );
        return json!({ "ok": ok, "message": "已调起系统「打开方式」" });
    }

    let apps = discover_installed_apps();
    let Some(editor) = apps.editors.iter().find(|e| e.id == app_id) else {
        return open_with_default_app(&spec.path);
    };

    if spec.is_dir && matches!(editor.id.as_str(), "notepad" | "hxd" | "textedit") {
        return open_with_default_app(&spec.path);
    }

    #[cfg(target_os = "macos")]
    if editor.exe.ends_with(".app") {
        let ok = spawn_detached(
            "open",
            &[
                OsString::from("-a"),
                OsString::from(&editor.exe),
                OsString::from(&spec.path),
            ],
            None,
            &[],
        );
        return json!({ "ok": ok, "message": format!("已使用 {} 打开", editor.label) });
    }

    let line = spec.line;
    let col = if spec.col > 0 { spec.col } else { 1 };
    let args: Vec<OsString> = if !spec.is_dir && line > 0 {
        match editor.supports_line.as_str() {
            "goto" => vec![
                OsString::from("--goto"),
                OsString::from(format!("{}:{line}:{col}", spec.path)),
            ],
            "npp" => vec![
                OsString::from(format!("-n{line}")),
                OsString::from(&spec.path),
            ],
            "jetbrains" => vec![
                OsString::from("--line"),
                OsString::from(line.to_string()),
                OsString::from(&spec.path),
            ],
            "colon" => vec![OsString::from(format!("{}:{line}:{col}", spec.path))],
            _ => vec![OsString::from(&spec.path)],
        }
    } else {
        vec![OsString::from(&spec.path)]
    };

    let cwd = if spec.is_dir {
        Some(PathBuf::from(&spec.path))
    } else {
        Path::new(&spec.path).parent().map(Path::to_path_buf)
    };
    let ok = spawn_detached(&editor.exe, &args, cwd.as_deref(), &[]);
    json!({
        "ok": ok,
        "message": if ok { format!("已使用 {} 打开", editor.label) } else { format!("启动 {} 失败", editor.label) }
    })
}

/// 4. Open terminal in the target file's parent directory (or directory itself).
pub fn open_terminal_at_path(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    let target_dir = if spec.exists {
        if spec.is_dir {
            Some(PathBuf::from(&spec.path))
        } else {
            Path::new(&spec.path).parent().map(Path::to_path_buf)
        }
    } else {
        find_nearest_existing_dir(&spec.path)
    };
    let Some(dir) = target_dir else {
        return json!({ "ok": false, "message": "目录不存在" });
    };
    #[cfg(any(windows, target_os = "macos"))]
    let dir_str = dir.to_string_lossy().into_owned();

    #[cfg(windows)]
    {
        let apps = discover_installed_apps();
        let term = apps.terminal;
        let ok = if let Some(ref t) = term {
            if t.id == "wt" {
                spawn_detached(
                    &t.exe,
                    &[OsString::from("-d"), OsString::from(&dir_str)],
                    Some(&dir),
                    &[],
                )
            } else {
                shell_execute_open(&t.exe, Some(&dir_str))
            }
        } else {
            false
        };
        json!({ "ok": ok, "message": if ok { "已在所在目录打开终端" } else { "打开终端失败" } })
    }

    #[cfg(target_os = "macos")]
    {
        let app_name = discover_installed_apps()
            .terminal
            .map(|t| t.label)
            .unwrap_or_else(|| "Terminal".to_string());
        let ok = spawn_detached(
            "open",
            &[
                OsString::from("-a"),
                OsString::from(app_name),
                OsString::from(&dir_str),
            ],
            None,
            &[],
        );
        json!({ "ok": ok, "message": "已在所在目录打开终端" })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(term) = discover_installed_apps().terminal {
            let ok = spawn_detached(&term.exe, &[], Some(&dir), &[]);
            return json!({ "ok": ok, "message": "已在所在目录打开终端" });
        }
        json!({ "ok": false, "message": "未检测到可用终端" })
    }
}

pub fn is_valid_external_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !trimmed.contains(char::is_whitespace)
}

/// 5. Open external HTTP/HTTPS URL in the default browser.
pub fn open_external_url(raw_url: &str) -> Value {
    let trimmed = raw_url.trim();
    if !is_valid_external_url(trimmed) {
        return json!({ "ok": false, "message": "仅支持合法的 http/https 链接" });
    }

    #[cfg(windows)]
    {
        let ok = shell_execute_open(trimmed, None);
        json!({ "ok": ok })
    }

    #[cfg(target_os = "macos")]
    {
        let ok = spawn_detached("open", &[OsString::from(trimmed)], None, &[]);
        json!({ "ok": ok })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let ok = spawn_detached("xdg-open", &[OsString::from(trimmed)], None, &[]);
        json!({ "ok": ok })
    }
}

/// 6. Native OS clipboard write fallback.
pub fn write_clipboard_native(text: &str) -> Value {
    #[cfg(not(windows))]
    use std::io::Write;

    #[cfg(windows)]
    {
        let ok = win32_write_clipboard(text);
        json!({ "ok": ok })
    }

    #[cfg(target_os = "macos")]
    {
        let Ok(mut child) = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return json!({ "ok": false });
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let ok = child.wait().is_ok_and(|s| s.success());
        json!({ "ok": ok })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let ok = child.wait().is_ok_and(|s| s.success());
                return json!({ "ok": ok });
            }
        }
        json!({ "ok": false })
    }
}

/// 7. Native OS clipboard read fallback.
pub fn read_clipboard_native() -> Value {
    #[cfg(windows)]
    {
        match win32_read_clipboard() {
            Some(text) => json!({ "ok": true, "text": text }),
            None => json!({ "ok": false, "text": "" }),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let Ok(out) = Command::new("pbpaste").stdin(Stdio::null()).output() else {
            return json!({ "ok": false, "text": "" });
        };
        json!({
            "ok": out.status.success(),
            "text": String::from_utf8_lossy(&out.stdout)
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ];
        for (bin, args) in candidates {
            if let Ok(out) = Command::new(bin).args(*args).stdin(Stdio::null()).output() {
                if out.status.success() {
                    return json!({ "ok": true, "text": String::from_utf8_lossy(&out.stdout) });
                }
            }
        }
        json!({ "ok": false, "text": "" })
    }
}

const MAX_HASH_FILE_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB safety cap

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a,
                0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            self.compress(chunk);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    #[allow(clippy::many_single_char_names)]
    fn compress(&mut self, block: &[u8]) {
        let mut w = [0u32; 64];
        for (dst, chunk) in w.iter_mut().take(16).zip(block.chunks_exact(4)) {
            *dst = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k, &wi) in SHA256_K.iter().zip(w.iter()) {
            let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(sum1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
            let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = sum0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (st, add) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *st = st.wrapping_add(add);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let last = self.buf;
        self.compress(&last);
        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613, 0xfd46_9501,
    0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193, 0xa679_438e, 0x49b4_0821,
    0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d, 0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8,
    0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed, 0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a,
    0xfffa_3942, 0x8771_f681, 0x6d9d_6122, 0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70,
    0x289b_7ec6, 0xeaa1_27fa, 0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665,
    0xf429_2244, 0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
    0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb, 0xeb86_d391,
];

struct Md5 {
    state: [u32; 4],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Md5 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            self.compress(chunk);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    #[allow(clippy::many_single_char_names)]
    fn compress(&mut self, block: &[u8]) {
        let mut m = [0u32; 16];
        for (dst, chunk) in m.iter_mut().zip(block.chunks_exact(4)) {
            *dst = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        let [mut a, mut b, mut c, mut d] = self.state;
        for (i, (&k, &s)) in MD5_K.iter().zip(MD5_S.iter()).enumerate() {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let temp = d;
            d = c;
            c = b;
            let rotated = a
                .wrapping_add(f)
                .wrapping_add(k)
                .wrapping_add(m[g])
                .rotate_left(s);
            b = b.wrapping_add(rotated);
            a = temp;
        }
        for (st, add) in self.state.iter_mut().zip([a, b, c, d]) {
            *st = st.wrapping_add(add);
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_le_bytes());
        let last = self.buf;
        self.compress(&last);
        let mut out = String::with_capacity(32);
        for word in self.state {
            for byte in word.to_le_bytes() {
                out.push_str(&format!("{byte:02x}"));
            }
        }
        out
    }
}

pub fn format_byte_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64 / 1024.0;
    let mut unit = UNITS[0];
    for &next_unit in &UNITS[1..] {
        if val < 1024.0 {
            break;
        }
        val /= 1024.0;
        unit = next_unit;
    }
    if val >= 100.0 {
        format!("{val:.1} {unit}")
    } else {
        format!("{val:.2} {unit}")
    }
}

/// 8. Lightweight file/directory metadata inspection for the File Info submenu.
pub fn stat_target_file(raw_path: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({
            "ok": true,
            "path": spec.path,
            "exists": false,
            "isDir": false,
            "sizeBytes": 0,
            "sizeHuman": "未找到"
        });
    }
    let size_bytes = std::fs::metadata(&spec.path)
        .map(|m| if m.is_dir() { 0 } else { m.len() })
        .unwrap_or(0);
    json!({
        "ok": true,
        "path": spec.path,
        "exists": true,
        "isDir": spec.is_dir,
        "sizeBytes": size_bytes,
        "sizeHuman": if spec.is_dir { "文件夹".to_string() } else { format_byte_size(size_bytes) }
    })
}

/// 9. Pure-Rust zero-dependency streaming SHA-256 / MD5 file checksum calculation.
pub fn hash_target_file(raw_path: &str, raw_algo: &str) -> Value {
    let Some(spec) = normalize_target_file_spec(raw_path, 0) else {
        return json!({ "ok": false, "message": "无法识别有效本地路径" });
    };
    if !spec.exists {
        return json!({ "ok": false, "message": "目标文件不存在" });
    }
    if spec.is_dir {
        return json!({ "ok": false, "message": "文件夹不支持直接计算单文件哈希" });
    }
    let meta = match std::fs::metadata(&spec.path) {
        Ok(m) => m,
        Err(_) => return json!({ "ok": false, "message": "无法读取文件属性" }),
    };
    let len = meta.len();
    if len > MAX_HASH_FILE_BYTES {
        return json!({
            "ok": false,
            "message": format!("文件较大（{}），超过 512 MB 安全上限", format_byte_size(len))
        });
    }

    let mut file = match File::open(&spec.path) {
        Ok(f) => f,
        Err(_) => return json!({ "ok": false, "message": "无法打开文件读取内容" }),
    };

    let algo = raw_algo.trim().to_ascii_lowercase();
    let mut buf = vec![0u8; 64 * 1024];

    match algo.as_str() {
        "sha256" | "sha-256" => {
            let mut hasher = Sha256::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(_) => return json!({ "ok": false, "message": "读取文件时发生 I/O 错误" }),
                }
            }
            let digest = hasher.finalize_hex();
            json!({
                "ok": true,
                "algo": "SHA-256",
                "hash": digest,
                "sizeBytes": len,
                "sizeHuman": format_byte_size(len)
            })
        }
        "md5" => {
            let mut hasher = Md5::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(_) => return json!({ "ok": false, "message": "读取文件时发生 I/O 错误" }),
                }
            }
            let digest = hasher.finalize_hex();
            json!({
                "ok": true,
                "algo": "MD5",
                "hash": digest,
                "sizeBytes": len,
                "sizeHuman": format_byte_size(len)
            })
        }
        _ => json!({ "ok": false, "message": format!("不支持的哈希算法: {raw_algo}") }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_electron_and_internal_env_vars() {
        let input = vec![
            (OsString::from("ELECTRON_RUN_AS_NODE"), OsString::from("1")),
            (OsString::from("NODE_OPTIONS"), OsString::from("--require foo")),
            (OsString::from("ANTIGRAVITY_CSRF_TOKEN"), OsString::from("secret")),
            (OsString::from("VSCODE_IPC_HOOK"), OsString::from("pipe")),
            (OsString::from("PATH"), OsString::from("/usr/bin")),
        ];
        let out = build_clean_gui_env_from(input);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, OsString::from("PATH"));
    }

    #[test]
    fn normalizes_windows_and_posix_file_specs() {
        let mut env_map = HashMap::new();
        env_map.insert("USERPROFILE".to_string(), "C:\\Users\\DemoUser".to_string());

        let win_home = Path::new("C:\\Users\\DemoUser");
        let w1 = normalize_target_file_spec_for_platform(
            "file:///C:/Users/DemoUser/project/main.rs#L12-L20",
            0,
            true,
            win_home,
            &env_map,
        )
        .expect("win file uri");
        assert_eq!(w1.path, "C:\\Users\\DemoUser\\project\\main.rs");
        assert_eq!(w1.line, 12);

        let w2 = normalize_target_file_spec_for_platform(
            "`%USERPROFILE%\\notes\\todo.md:42:7`",
            0,
            true,
            win_home,
            &env_map,
        )
        .expect("win env var path");
        assert_eq!(w2.path, "C:\\Users\\DemoUser\\notes\\todo.md");
        assert_eq!(w2.line, 42);
        assert_eq!(w2.col, 7);

        let w3 = normalize_target_file_spec_for_platform(
            "vscode-file://vscode-app/c%3A/Users/DemoUser/shot.png?version=1",
            0,
            true,
            win_home,
            &env_map,
        )
        .expect("vscode-file win uri");
        assert_eq!(w3.path, "c:\\Users\\DemoUser\\shot.png");

        let posix_home = Path::new("/home/demouser");
        let p1 = normalize_target_file_spec_for_platform(
            "~/src/app%20dir/index.js#L9C4",
            0,
            false,
            posix_home,
            &HashMap::new(),
        )
        .expect("posix tilde");
        assert_eq!(p1.path, "/home/demouser/src/app%20dir/index.js");
        assert_eq!(p1.line, 9);
        assert_eq!(p1.col, 4);

        let p2 = normalize_target_file_spec_for_platform(
            "file:///home/demouser/my%20file.txt",
            0,
            false,
            posix_home,
            &HashMap::new(),
        )
        .expect("posix file uri");
        assert_eq!(p2.path, "/home/demouser/my file.txt");

        let p3 = normalize_target_file_spec_for_platform(
            "vscode-file://vscode-app/home/demouser/media/pic.png",
            0,
            false,
            posix_home,
            &HashMap::new(),
        )
        .expect("vscode-file posix uri");
        assert_eq!(p3.path, "/home/demouser/media/pic.png");
    }

    #[test]
    fn validates_external_urls_strictly() {
        assert!(is_valid_external_url("https://github.com/"));
        assert!(is_valid_external_url("http://example.com/a?b=1"));
        assert!(!is_valid_external_url("javascript:alert(1)"));
        assert!(!is_valid_external_url("file:///etc/passwd"));
        assert!(!is_valid_external_url("https://example.com/bad url"));
    }

    #[test]
    fn encodes_and_decodes_utf16_nul_bounded() {
        let sample = "你好 Antigravity 🚀";
        let mut buf = encode_utf16_nul(sample);
        assert_eq!(buf.last().copied(), Some(0));
        // Append trailing garbage after NUL terminator to confirm bounded stop
        buf.extend_from_slice(&[b'X' as u16, b'Y' as u16]);
        assert_eq!(decode_utf16_nul_bounded(&buf), sample);
    }

    #[test]
    fn parses_custom_editors_config_safely() {
        let raw = r#"{
            "editors": [
                { "id": "jadx", "label": "JADX GUI", "exe": "C:\\Tools\\jadx-gui.exe", "supportsLine": "none" },
                { "id": "ed", "label": "Custom Code", "exe": "/usr/bin/code", "supportsLine": "goto" },
                { "id": "pc", "label": "PyCharm", "exe": "/usr/bin/pycharm", "supportsLine": "jetbrains" },
                { "id": "", "label": "Missing ID", "exe": "/bin/true" },
                { "id": "badmode", "label": "Fallback Mode", "exe": "/bin/echo", "supportsLine": "weird" }
            ]
        }"#;
        let parsed = parse_custom_editors_json(raw);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].id, "jadx");
        assert_eq!(parsed[1].supports_line, "goto");
        assert_eq!(parsed[2].supports_line, "jetbrains");
        assert_eq!(parsed[3].supports_line, "none");
        assert!(parse_custom_editors_json("not json").is_empty());
    }

    #[test]
    fn verifies_sha256_and_md5_official_vectors() {
        let sha256_of = |data: &[u8]| {
            let mut h = Sha256::new();
            // Exercise chunked streaming across arbitrary split boundaries
            for part in data.chunks(7) {
                h.update(part);
            }
            h.finalize_hex()
        };
        assert_eq!(
            sha256_of(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_of(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_of(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let md5_of = |data: &[u8]| {
            let mut h = Md5::new();
            for part in data.chunks(11) {
                h.update(part);
            }
            h.finalize_hex()
        };
        assert_eq!(md5_of(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_of(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_of(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
    }

    #[test]
    fn formats_sizes_and_hashes_real_file() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(5551), "5.42 KB");
        assert_eq!(format_byte_size(426_496), "416.5 KB");

        let tmp = std::env::temp_dir().join(format!("agy-ctx-hash-test-{}.bin", std::process::id()));
        std::fs::write(&tmp, b"abc").expect("write temp file");
        let path_str = tmp.to_string_lossy().into_owned();

        let st = stat_target_file(&path_str);
        assert_eq!(st.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(st.get("exists").and_then(Value::as_bool), Some(true));
        assert_eq!(st.get("sizeBytes").and_then(Value::as_u64), Some(3));

        let sha = hash_target_file(&path_str, "sha256");
        assert_eq!(
            sha.get("hash").and_then(Value::as_str),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );

        let md5 = hash_target_file(&path_str, "md5");
        assert_eq!(
            md5.get("hash").and_then(Value::as_str),
            Some("900150983cd24fb0d6963f7d28e17f72")
        );

        let _ = std::fs::remove_file(&tmp);
    }
}
